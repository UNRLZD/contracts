//! v1.7 C70-42 slice A (docs/contracts/ta-170-route-op.md §8.1, parts 1-4): `Op::Route` decodes and is refused until
//! its dispatch is built (sending nothing), the typed Rhea legs (refused in a Chain), every refusal of `check_route`
//! (§3 rows 1-14 and the §1.1 graph rules) and the accepted shapes of §5.4, `split`, the flow fractions φ and the
//! scaled bounds (§2.4), and the leg minimum's rounding at the u128 edge. Each refusal case is one edit of an accepted
//! route, which the same test asserts is accepted, so the code seen is the rule's own.
use super::*;
use crate::chain::route::*;
use crate::chain::{
    check_chain, leg_info, mul_div_ceil, Chain, ChainLeg, ChainRate, Env, PlachHop, RheaPathHop, E_CHAIN_LEG,
    E_CHAIN_MID, E_CHAIN_MIN, E_CHAIN_OVERLAP, E_CHAIN_SAME_DEX, TGAS,
};
use crate::venues::{self, CurveTrade};
use near_sdk::serde_json::{self, json, Value};

const CL: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PL: &str = "dex.intear.near";
const G: u64 = 80 * TGAS;
const WRAP: &str = "wrap.near";
const USDC: &str = "usdc.near";
const USDT: &str = "usdt.near";
const ZEC: &str = "zec.omft.near";
const X: &str = "meme.near";

fn allow() -> Vec<Dex> {
    vec![
        Dex { id: a(CL), kind: DexKind::RheaClassic },
        Dex { id: a(DCL), kind: DexKind::RheaDcl },
        Dex { id: a(PL), kind: DexKind::Plach },
        Dex { id: a("nearrr-fun.near"), kind: DexKind::FactoryCurve(venues::FactoryPad::Nearrr) },
        Dex { id: a("umbrafun.near"), kind: DexKind::TokenCurve(venues::TokenPad::Umbra) },
        Dex { id: a("factory.shardsmarket.near"), kind: DexKind::ShardsToken },
        Dex { id: a("exchange.kelytradevs.near"), kind: DexKind::Kelytra },
        Dex { id: a("patata-monster.near"), kind: DexKind::AidolsCurve(venues::AidolsPad::Patata) },
    ]
}

fn check(r: &RouteOp) -> Result<RoutePlan, &'static str> {
    let (m, w, al, f) = (me(), a(WRAP), allow(), a("fees.near"));
    check_route(&Env { me: &m, wrap: &w, allow: &al, referrer: &f, fee_bps: 100, now_ns: T0 }, r)
}

fn code(r: &RouteOp) -> &'static str {
    check(r).err().unwrap_or("accepted")
}

fn classic(pool: u64, out: &str) -> ChainLeg {
    ChainLeg::RheaSwap {
        dex: a(CL),
        hops: vec![RheaPathHop { pool_id: pool, token_out: a(out) }],
        gas: U64(G),
    }
}

fn dcl(pools: &[&str]) -> ChainLeg {
    ChainLeg::DclSwap { dex: a(DCL), pool_ids: pools.iter().map(|p| p.to_string()).collect(), gas: U64(G) }
}

fn plach(asset_in: &str, asset_out: &str) -> ChainLeg {
    ChainLeg::PlachSwap {
        dex: a(PL),
        swaps: vec![PlachHop {
            dex_id: "slimedragon.near/xyk".into(),
            message: "AA==".into(),
            asset_in: asset_in.into(),
            asset_out: asset_out.into(),
        }],
        min_out: U128(0),
        gas: U64(G),
    }
}

fn curve(venue: &str, market: Option<&str>, quote: Option<&str>) -> CurveTrade {
    CurveTrade {
        venue: a(venue),
        market: market.map(Into::into),
        quote: quote.map(a),
        amount: U128(0),
        min_out: U128(0),
        max_out: None,
        gas: U64(G),
        setup: false,
    }
}

fn exact(leg: ChainLeg, to: u8, amount: u128, min: u128) -> RouteLeg {
    RouteLeg { leg, from: 0, to, input: LegIn::Exact { amount: U128(amount), min_out: U128(min) } }
}

fn share(leg: ChainLeg, from: u8, to: u8, bps: u16, out: u128, per: u128) -> RouteLeg {
    RouteLeg {
        leg,
        from,
        to,
        input: LegIn::Share { bps, rate: ChainRate { out: U128(out), per: U128(per) } },
    }
}

fn mid(t: &str, min: u128, max: u128) -> RouteMid {
    RouteMid { token: a(t), min_mid: U128(min), max_mid: U128(max) }
}

fn layer(legs: Vec<RouteLeg>, mids: Vec<RouteMid>) -> RouteLayer {
    RouteLayer { legs, mids }
}

fn route(tin: &str, amount: u128, tout: &str, min_final: u128, layers: Vec<RouteLayer>) -> RouteOp {
    RouteOp { token_in: a(tin), amount: U128(amount), token_out: a(tout), min_final: U128(min_final), layers }
}

/// GF-R9: NEAR -> USDC (classic) and NEAR -> USDT (DCL), then USDC -> X (DCL) and USDT -> X (classic).
fn two_mids() -> RouteOp {
    route(
        WRAP,
        1000,
        X,
        200,
        vec![
            layer(
                vec![
                    exact(classic(1, USDC), 1, 600, 60),
                    exact(dcl(&["wrap.near|usdt.near|100"]), 2, 400, 40),
                ],
                vec![mid(USDC, 60, 70), mid(USDT, 40, 50)],
            ),
            layer(
                vec![
                    share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 2, 1),
                    share(classic(2, X), 2, 0, 10_000, 2, 1),
                ],
                vec![],
            ),
        ],
    )
}

/// GF-R11: USDC (middle 1, layer 1) is consumed in layer 3, beside NEAR -> ZEC -> USDT -> X.
fn skip() -> RouteOp {
    route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(
                vec![
                    exact(classic(1, USDC), 1, 500, 50),
                    exact(dcl(&["wrap.near|zec.omft.near|100"]), 2, 500, 50),
                ],
                vec![mid(USDC, 50, 60), mid(ZEC, 50, 60)],
            ),
            layer(vec![share(classic(2, USDT), 2, 3, 10_000, 1, 1)], vec![mid(USDT, 50, 60)]),
            layer(
                vec![
                    share(dcl(&["usdt.near|meme.near|100"]), 3, 0, 10_000, 1, 1),
                    share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 1, 1),
                ],
                vec![],
            ),
        ],
    )
}

/// GF-R8: NEAR -> ZEC (classic), then ZEC -> apple through its Umbra curve (a Q-paid curve buy).
fn curve_route() -> RouteOp {
    route(
        WRAP,
        NEAR,
        "apple.umbrafun.near",
        50,
        vec![
            layer(vec![exact(classic(6065, ZEC), 1, NEAR, 100)], vec![mid(ZEC, 100, 110)]),
            layer(
                vec![share(
                    ChainLeg::CurveBuy(curve("apple.umbrafun.near", None, Some(ZEC))),
                    1,
                    0,
                    10_000,
                    1,
                    2,
                )],
                vec![],
            ),
        ],
    )
}

fn with(mut r: RouteOp, f: impl FnOnce(&mut RouteOp)) -> RouteOp {
    f(&mut r);
    r
}

// ======================= §3 rows 1-4 =======================

#[test]
fn route_row1_bad_op() {
    assert_eq!(code(&two_mids()), "accepted");
    assert_eq!(code(&with(two_mids(), |r| r.amount = U128(0))), "E_BAD_OP");
    assert_eq!(code(&with(two_mids(), |r| r.min_final = U128(0))), "E_BAD_OP");
    assert_eq!(code(&with(two_mids(), |r| r.token_out = a(WRAP))), "E_BAD_OP");
    assert_eq!(code(&with(two_mids(), |r| r.token_in = me())), "E_BAD_OP");
    assert_eq!(code(&with(two_mids(), |r| r.token_out = me())), "E_BAD_OP");
}

#[test]
fn route_row2_counts() {
    assert_eq!(code(&with(two_mids(), |r| r.layers.clear())), E_ROUTE_SHAPE, "no layer");
    assert_eq!(code(&with(two_mids(), |r| r.layers[1].legs.clear())), E_ROUTE_SHAPE, "a layer without legs");
    // one leg in all is a plain swap
    let one = route(WRAP, 10, X, 1, vec![layer(vec![exact(classic(1, X), 0, 10, 1)], vec![])]);
    assert_eq!(code(&one), E_ROUTE_SHAPE);
    // MAX_ROUTE_LEGS: 16 parallel legs are accepted, 17 refused
    // at MIN_SWAP_GAS: 16 legs of 80 TGas pass rule 15's 940 (B2), which `route_rule15_over_940` pins
    let par = |n: u64| {
        let light = |p: u64| ChainLeg::RheaSwap {
            dex: a(CL),
            hops: vec![RheaPathHop { pool_id: p, token_out: a(X) }],
            gas: U64(crate::MIN_SWAP_GAS * TGAS),
        };
        let legs = (1..=n).map(|p| exact(light(p), 0, 1, 1)).collect();
        route(WRAP, u128::from(n), X, u128::from(n), vec![layer(legs, vec![])])
    };
    assert_eq!(MAX_ROUTE_LEGS, 16);
    assert_eq!(code(&par(16)), "accepted");
    assert_eq!(code(&par(17)), E_ROUTE_SHAPE);
}

#[test]
fn route_row3_last_layer_and_indexes() {
    assert_eq!(
        code(&with(two_mids(), |r| r.layers[1].mids.push(mid(ZEC, 1, 1)))),
        E_ROUTE_SHAPE,
        "last layer mids"
    );
    assert_eq!(code(&with(two_mids(), |r| r.layers[1].legs[0].from = 3)), E_ROUTE_SHAPE, "from out of range");
    assert_eq!(code(&with(two_mids(), |r| r.layers[0].legs[0].to = 3)), E_ROUTE_SHAPE, "to out of range");
}

/// Row 4 and mutant 6: wNEAR is never a middle (NL-05), on a route that is valid with any other token there.
#[test]
fn route_row4_middles() {
    let sell = |q: &str| {
        route(
            X,
            1000,
            USDC,
            50,
            vec![
                layer(vec![exact(classic(3, q), 1, 1000, 50)], vec![mid(q, 50, 60)]),
                layer(vec![share(dcl(&[&format!("{q}|usdc.near|100")]), 1, 0, 10_000, 1, 1)], vec![]),
            ],
        )
    };
    assert_eq!(code(&sell(ZEC)), "accepted");
    assert_eq!(code(&sell(WRAP)), E_CHAIN_LEG, "wNEAR as a middle");
    let m = |f: fn(&mut RouteMid)| code(&with(two_mids(), |r| f(&mut r.layers[0].mids[0])));
    assert_eq!(m(|x| x.token = me()), E_CHAIN_MID, "the account");
    assert_eq!(m(|x| x.token = a(X)), E_CHAIN_MID, "token_out");
    assert_eq!(m(|x| x.min_mid = U128(0)), E_CHAIN_MID);
    assert_eq!(m(|x| x.min_mid = U128(71)), E_CHAIN_MID, "min_mid > max_mid");
    assert_eq!(code(&with(two_mids(), |r| r.layers[0].mids[1].token = a(USDC))), E_CHAIN_MID, "a duplicate");
    let tin = with(sell(ZEC), |r| r.layers[0].mids[0].token = a(X));
    assert_eq!(code(&tin), E_CHAIN_MID, "token_in");
}

// ======================= §3 row 5: the graph (§1.1) =======================

#[test]
fn route_graph_orphan_middle() {
    // USDT is produced and never consumed (it would stay locked and unmeasured): mutant 22
    let r = with(two_mids(), |r| {
        r.layers[1].legs.pop();
        r.min_final = U128(120);
    });
    assert_eq!(code(&r), E_ROUTE_SHAPE);
}

#[test]
fn route_graph_unproduced_middle() {
    let r = with(two_mids(), |r| r.layers[0].legs[1].to = 0);
    assert_eq!(code(&r), E_ROUTE_SHAPE);
}

#[test]
fn route_graph_middle_consumed_in_two_layers() {
    assert_eq!(code(&skip()), "accepted");
    // USDC is also spent in layer 2 (mutant 23): valid in every other way (shares 5,000 + 5,000, distinct pools)
    let r = with(skip(), |r| {
        r.layers[1].legs.push(share(dcl(&["usdc.near|meme.near|200"]), 1, 0, 5_000, 1, 1));
        r.layers[2].legs[1].input =
            LegIn::Share { bps: 5_000, rate: ChainRate { out: U128(1), per: U128(1) } };
    });
    assert_eq!(code(&r), E_ROUTE_SHAPE);
}

#[test]
fn route_graph_from_and_to() {
    assert_eq!(code(&with(skip(), |r| r.layers[0].legs[0].to = 3)), E_ROUTE_SHAPE, "a later layer's middle");
    assert_eq!(
        code(&with(skip(), |r| r.layers[1].legs[0].from = 3)),
        E_ROUTE_SHAPE,
        "its own layer's middle"
    );
    assert_eq!(
        code(&with(two_mids(), |r| r.layers[1].legs[0].from = 0)),
        E_ROUTE_SHAPE,
        "from 0 outside layer 1"
    );
    assert_eq!(
        code(&with(two_mids(), |r| r.layers[0].legs[0].from = 1)),
        E_ROUTE_SHAPE,
        "a middle on layer 1"
    );
    // a layer 2 leg paying an earlier layer's middle (a merge into one middle, §9.1)
    let r = with(skip(), |r| r.layers[1].legs[0].to = 1);
    assert_eq!(code(&r), E_ROUTE_SHAPE);
}

// ======================= §3 rows 6-7 =======================

/// GF-R7: one middle split across two DCL paths in layer 2 (parallel legs on one DEX are allowed).
fn split_l2(b1: u16, b2: u16) -> RouteOp {
    route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(vec![exact(classic(1, USDC), 1, 1000, 100)], vec![mid(USDC, 100, 120)]),
            layer(
                vec![
                    share(dcl(&["usdc.near|meme.near|100"]), 1, 0, b1, 1, 1),
                    share(dcl(&["usdc.near|meme.near|2000"]), 1, 0, b2, 1, 1),
                ],
                vec![],
            ),
        ],
    )
}

#[test]
fn route_row6_shares() {
    assert_eq!(code(&split_l2(6_000, 4_000)), "accepted");
    assert_eq!(code(&split_l2(6_000, 3_999)), E_ROUTE_SHARE, "shares sum to 9,999");
    assert_eq!(code(&split_l2(6_001, 4_000)), E_ROUTE_SHARE, "shares sum to 10,001");
    assert_eq!(code(&split_l2(10_000, 0)), E_ROUTE_SHARE, "a 0 share");
    let rate0 = with(two_mids(), |r| {
        r.layers[1].legs[0].input =
            LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(2), per: U128(0) } }
    });
    assert_eq!(code(&rate0), E_ROUTE_SHARE, "an invalid rate");
    let l1 = with(two_mids(), |r| {
        r.layers[0].legs[0].input =
            LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(1), per: U128(1) } }
    });
    assert_eq!(code(&l1), E_ROUTE_SHARE, "a share on layer 1");
    let l2 = with(two_mids(), |r| {
        r.layers[1].legs[0].input = LegIn::Exact { amount: U128(1), min_out: U128(120) }
    });
    assert_eq!(code(&l2), E_ROUTE_SHARE, "an exact amount on layer 2");
}

/// Row 7 and mutant 20.
#[test]
fn route_row7_amount() {
    assert_eq!(code(&with(two_mids(), |r| r.amount = U128(1001))), E_ROUTE_AMOUNT);
    assert_eq!(code(&with(two_mids(), |r| r.amount = U128(999))), E_ROUTE_AMOUNT);
    let zero = with(two_mids(), |r| {
        r.layers[0].legs[0].input = LegIn::Exact { amount: U128(1000), min_out: U128(60) };
        r.layers[0].legs[1].input = LegIn::Exact { amount: U128(0), min_out: U128(40) };
    });
    assert_eq!(code(&zero), E_ROUTE_AMOUNT, "an exact amount of 0");
}

// ======================= §3 rows 8-11 =======================

#[test]
fn route_row8_raw_and_untyped_fields() {
    let leg = |l: ChainLeg| code(&with(two_mids(), |r| r.layers[1].legs[0].leg = l));
    assert_eq!(
        leg(ChainLeg::FtTransferCall {
            token: a(USDC),
            receiver_id: a(DCL),
            amount: U128(0),
            msg: dcl_leg_msg(&["usdc.near|meme.near|100".into()], &a(X), 120, &a("fees.near"), true),
            gas: U64(G),
        }),
        E_ROUTE_SHAPE,
        "a raw message leg"
    );
    assert_eq!(
        leg(ChainLeg::IntentsFund { signed_quote: "{}".into(), signature: "s".into() }),
        E_ROUTE_SHAPE
    );
    let pdn = ChainLeg::PlachDepositNear { dex: a(PL), amount: U128(600), msg: "{}".into(), gas: U64(G) };
    assert_eq!(code(&with(two_mids(), |r| r.layers[0].legs[0].leg = pdn)), E_ROUTE_SHAPE);
    // a typed body's own amount and min fields are 0; no max_out; setup on layer 1 only
    assert_eq!(code(&curve_route()), "accepted");
    let cv = |f: fn(&mut CurveTrade)| {
        code(&with(curve_route(), |r| {
            if let ChainLeg::CurveBuy(t) = &mut r.layers[1].legs[0].leg {
                f(t)
            }
        }))
    };
    assert_eq!(cv(|t| t.amount = U128(7)), E_ROUTE_SHAPE);
    assert_eq!(cv(|t| t.min_out = U128(50)), E_ROUTE_SHAPE);
    assert_eq!(cv(|t| t.max_out = Some(U128(60))), E_ROUTE_SHAPE);
    assert_eq!(cv(|t| t.setup = true), E_ROUTE_SHAPE);
    let pl = with(plach_route(), |r| {
        if let ChainLeg::PlachSwap { min_out, .. } = &mut r.layers[1].legs[0].leg {
            *min_out = U128(5)
        }
    });
    assert_eq!(code(&plach_route()), "accepted");
    assert_eq!(code(&pl), E_ROUTE_SHAPE);
    assert_eq!(code(&shards_route()), "accepted");
    let sh = with(shards_route(), |r| {
        if let ChainLeg::ShardsSell { amount, .. } = &mut r.layers[0].legs[0].leg {
            *amount = U128(1000)
        }
    });
    assert_eq!(code(&sh), E_ROUTE_SHAPE);
    let sh = with(shards_route(), |r| {
        if let ChainLeg::ShardsBuy { min_out, .. } = &mut r.layers[1].legs[0].leg {
            *min_out = U128(10)
        }
    });
    assert_eq!(code(&sh), E_ROUTE_SHAPE);
    // a Shards buy is paid in a middle (layers 2..n)
    let buy1 = route(
        WRAP,
        2,
        "bb.factory.shardsmarket.near",
        2,
        vec![layer(
            vec![
                exact(
                    ChainLeg::ShardsBuy {
                        token: a("bb.factory.shardsmarket.near"),
                        amount: U128(0),
                        min_out: U128(0),
                        gas: U64(G),
                    },
                    0,
                    1,
                    1,
                ),
                exact(classic(4, "bb.factory.shardsmarket.near"), 0, 1, 1),
            ],
            vec![],
        )],
    );
    assert_eq!(code(&buy1), E_ROUTE_SHAPE);
}

/// GF-R3: NEAR -> ZEC (classic), then ZEC -> X through Plach (a Plach leg paying token_out).
fn plach_route() -> RouteOp {
    route(
        WRAP,
        1000,
        X,
        50,
        vec![
            layer(vec![exact(classic(1, ZEC), 1, 1000, 100)], vec![mid(ZEC, 100, 110)]),
            layer(vec![share(plach("nep141:zec.omft.near", "nep141:meme.near"), 1, 0, 10_000, 1, 2)], vec![]),
        ],
    )
}

/// GF-R8: a Shards sell -> its quote (ZEC) -> a Shards buy.
fn shards_route() -> RouteOp {
    let sh = |t: &str, sell: bool| {
        let (token, amount, min_out, gas) = (a(t), U128(0), U128(0), U64(60 * TGAS));
        if sell {
            ChainLeg::ShardsSell { token, amount, min_out, gas }
        } else {
            ChainLeg::ShardsBuy { token, amount, min_out, gas }
        }
    };
    route(
        "aa.factory.shardsmarket.near",
        1000,
        "bb.factory.shardsmarket.near",
        10,
        vec![
            layer(vec![exact(sh("aa.factory.shardsmarket.near", true), 1, 1000, 10)], vec![mid(ZEC, 10, 20)]),
            layer(vec![share(sh("bb.factory.shardsmarket.near", false), 1, 0, 10_000, 1, 1)], vec![]),
        ],
    )
}

/// §10 Q2 (until S6 has run): a Plach leg never pays a middle (GF-R4 is refused); paying token_out it is accepted.
#[test]
fn route_q2_plach_never_pays_a_middle() {
    let r = with(two_mids(), |r| r.layers[0].legs[0].leg = plach("nep141:wrap.near", "nep141:usdc.near"));
    assert_eq!(code(&r), E_CHAIN_LEG);
    let p = check(&plach_route()).unwrap();
    assert_eq!((p.legs[1].out.as_str(), p.legs[1].min_out, p.legs[1].proof), (X, 1, "token"));
}

/// Row 9: each leg reads its `from` and pays its `to` (planned and re-parsed); the parser's own codes.
#[test]
fn route_row9_leg_tokens() {
    assert_eq!(
        code(&with(two_mids(), |r| r.layers[0].legs[0].leg = classic(1, USDT))),
        E_CHAIN_LEG,
        "pays another"
    );
    // a curve buy paid in another token than its source middle
    let r = with(curve_route(), |r| {
        r.layers[1].legs[0].leg = ChainLeg::CurveBuy(curve("apple.umbrafun.near", None, Some(USDC)))
    });
    assert_eq!(code(&r), E_CHAIN_LEG);
    // the classic parser's own: a path back into its input
    let r = with(two_mids(), |r| {
        r.layers[0].legs[0].leg = ChainLeg::RheaSwap {
            dex: a(CL),
            hops: vec![
                RheaPathHop { pool_id: 1, token_out: a(USDC) },
                RheaPathHop { pool_id: 9, token_out: a(WRAP) },
            ],
            gas: U64(G),
        }
    });
    assert_eq!(code(&r), msg::E_BAD_MSG);
    // a typed Rhea leg names its family's DEX
    let r = with(two_mids(), |r| {
        r.layers[0].legs[0].leg = ChainLeg::RheaSwap {
            dex: a(DCL),
            hops: vec![RheaPathHop { pool_id: 1, token_out: a(USDC) }],
            gas: U64(G),
        }
    });
    assert_eq!(code(&r), "E_BAD_DEX");
    // and its family's gas
    let r = with(two_mids(), |r| {
        r.layers[0].legs[0].leg = ChainLeg::RheaSwap {
            dex: a(CL),
            hops: vec![RheaPathHop { pool_id: 1, token_out: a(USDC) }],
            gas: U64(251 * TGAS),
        }
    });
    assert_eq!(code(&r), "E_GAS");
}

/// Row 10 and mutant 18: no Kelytra or Nearrr leg. A Nearrr sell plans as a plain leg, so only the venue rule refuses it.
#[test]
fn route_row10_kelytra_nearrr() {
    let tok = "tok.nearrr-fun.near";
    let nearrr = |venue: &str| ChainLeg::CurveSell(curve(venue, Some(tok), None));
    let r = |leg: ChainLeg| {
        route(
            tok,
            2000,
            WRAP,
            20,
            vec![layer(vec![exact(leg, 0, 1000, 10), exact(classic(9, WRAP), 0, 1000, 10)], vec![])],
        )
    };
    let (m, w, al, f) = (me(), a(WRAP), allow(), a("fees.near"));
    let e = Env { me: &m, wrap: &w, allow: &al, referrer: &f, fee_bps: 100, now_ns: T0 };
    let probe = ChainLeg::CurveSell(CurveTrade {
        amount: U128(1000),
        min_out: U128(10),
        ..curve("nearrr-fun.near", Some(tok), None)
    });
    assert!(leg_info(&e, &probe, false).is_ok(), "the Nearrr sell plans as a plain leg");
    assert_eq!(code(&r(nearrr("nearrr-fun.near"))), E_CHAIN_LEG);
    assert_eq!(code(&r(classic(8, WRAP))), "accepted", "the same route without it");
    let kel = ChainLeg::CurveSell(CurveTrade {
        market: Some("0".into()),
        gas: U64(crate::tests::KEL_SELL_TGAS * TGAS),
        ..curve("exchange.kelytradevs.near", None, None)
    });
    assert_eq!(code(&r(kel)), E_CHAIN_LEG);
}

/// Row 11 and mutant 8: only layer 1 attaches native NEAR. An Aidols Q-paid buy registers storage with NEAR.
#[test]
fn route_row11_native_near_outside_layer1() {
    let patata = crate::venues::PATATA;
    let r = |l2: ChainLeg| {
        route(
            WRAP,
            NEAR,
            "x.patata-monster.near",
            50,
            vec![
                layer(vec![exact(classic(6066, patata), 1, NEAR, 100)], vec![mid(patata, 100, 110)]),
                layer(vec![share(l2, 1, 0, 10_000, 1, 2)], vec![]),
            ],
        )
    };
    let aidols = CurveTrade {
        quote: Some(a(patata)),
        gas: U64(60 * TGAS),
        ..curve("patata-monster.near", Some("x.patata-monster.near"), None)
    };
    assert_eq!(code(&r(ChainLeg::CurveBuy(aidols))), E_CHAIN_LEG);
    assert_eq!(
        code(&r(dcl(&["patata.gaypad.j1-racing.near|x.patata-monster.near|100"]))),
        "accepted",
        "a DCL leg there"
    );
}

/// Row 11: at most one layer 1 leg settles on the measured liquid delta, and then no other leg attaches NEAR.
#[test]
fn route_row11_one_measured_leg() {
    let tok = "abc.umbrafun.near";
    let buy = || ChainLeg::CurveBuy(curve(tok, None, None));
    let r = |l2: ChainLeg| {
        route(
            WRAP,
            2 * NEAR,
            tok,
            200,
            vec![layer(vec![exact(buy(), 0, NEAR, 100), exact(l2, 0, NEAR, 100)], vec![])],
        )
    };
    let p = check(&r(classic(5, tok))).unwrap();
    assert!(p.legs[0].measured.is_some() && p.legs[0].native_out == NEAR, "the curve buy is measured");
    assert_eq!(code(&r(buy())), E_ROUTE_SHAPE, "two measured legs");
    assert_eq!(
        code(&r(plach("near", &format!("nep141:{tok}")))),
        E_ROUTE_SHAPE,
        "a measured leg and a deposit_near"
    );
}

// ======================= §3 rows 12-14 =======================

/// Row 12 and mutant 7 (NL-06 on the graph); parallel legs on one DEX stay allowed (GF-R2, GF-R7).
#[test]
fn route_row12_same_dex_on_a_middle() {
    let r = with(two_mids(), |r| r.layers[1].legs[0].leg = classic(7, X));
    assert_eq!(code(&r), E_CHAIN_SAME_DEX);
    let r = with(skip(), |r| r.layers[2].legs[1].leg = classic(7, X));
    assert_eq!(code(&r), E_CHAIN_SAME_DEX, "a skip-layer middle");
}

#[test]
fn route_row13_overlap() {
    // one pool twice inside one leg (the whole route counts, §3 row 13), on a path the DCL walk accepts (B0 L3):
    // usdc -> zec -> usdc -> meme
    let twice = with(two_mids(), |r| {
        r.layers[1].legs[0].leg =
            dcl(&["usdc.near|zec.omft.near|100", "usdc.near|zec.omft.near|100", "usdc.near|meme.near|100"])
    });
    assert_eq!(code(&twice), E_CHAIN_OVERLAP, "a pool twice in one leg");
    assert_eq!(
        code(&with(two_mids(), |r| r.layers[1].legs[1].leg = classic(1, X))),
        E_CHAIN_OVERLAP,
        "a pool used twice"
    );
    let r = with(two_mids(), |r| {
        r.layers[0].legs[1].leg = dcl(&["wrap.near|usdc.near|100", "usdc.near|usdt.near|100"])
    });
    assert_eq!(code(&r), E_CHAIN_OVERLAP, "through another middle");
    let r = with(two_mids(), |r| {
        r.layers[1].legs[0].leg = dcl(&["usdc.near|wrap.near|100", "wrap.near|meme.near|100"])
    });
    assert_eq!(code(&r), E_CHAIN_OVERLAP, "through token_in");
}

#[test]
fn route_row14_bounds_at_their_floor() {
    assert_eq!(code(&with(two_mids(), |r| r.min_final = U128(201))), E_CHAIN_MIN);
    assert_eq!(code(&with(two_mids(), |r| r.layers[0].mids[0].min_mid = U128(61))), E_CHAIN_MID);
    // min⁰ of a share leg rounds its rate up: ceil(100 × 1/2) = 50 (mutant 3)
    assert_eq!(code(&with(curve_route(), |r| r.min_final = U128(51))), E_CHAIN_MIN);
    assert_eq!(check(&curve_route()).unwrap().min0, vec![100, 50]);
}

// ======================= §5.4 accepted shapes =======================

#[test]
fn route_accepted_shapes() {
    // GF-R1 (classic + DCL split), GF-R2 (two DCL paths)
    let gf1 = route(
        WRAP,
        1000,
        X,
        100,
        vec![layer(
            vec![exact(classic(1, X), 0, 600, 60), exact(dcl(&["wrap.near|meme.near|100"]), 0, 400, 40)],
            vec![],
        )],
    );
    let gf2 = route(
        WRAP,
        1000,
        X,
        100,
        vec![layer(
            vec![
                exact(dcl(&["wrap.near|meme.near|100"]), 0, 600, 60),
                exact(dcl(&["wrap.near|meme.near|2000"]), 0, 400, 40),
            ],
            vec![],
        )],
    );
    // GF-R5: three venues in sequence
    let gf5 = route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(vec![exact(classic(1, USDC), 1, 1000, 100)], vec![mid(USDC, 100, 110)]),
            layer(
                vec![share(dcl(&["usdc.near|usdt.near|100"]), 1, 2, 10_000, 1, 1)],
                vec![mid(USDT, 100, 110)],
            ),
            layer(vec![share(classic(2, X), 2, 0, 10_000, 1, 1)], vec![]),
        ],
    );
    // GF-R6: 4 layers, 5 legs, 4 venues (a split in layer 1, then a curve, classic and Plach in sequence)
    let apple = "apple.umbrafun.near";
    let gf6 = route(
        WRAP,
        1000,
        USDT,
        25,
        vec![
            layer(
                vec![
                    exact(classic(1, ZEC), 1, 600, 60),
                    exact(dcl(&["wrap.near|zec.omft.near|100"]), 1, 400, 40),
                ],
                vec![mid(ZEC, 100, 110)],
            ),
            layer(
                vec![share(ChainLeg::CurveBuy(curve(apple, None, Some(ZEC))), 1, 2, 10_000, 1, 1)],
                vec![mid(apple, 100, 110)],
            ),
            layer(vec![share(classic(2, X), 2, 3, 10_000, 1, 2)], vec![mid(X, 50, 60)]),
            layer(vec![share(plach("nep141:meme.near", "nep141:usdt.near"), 3, 0, 10_000, 1, 2)], vec![]),
        ],
    );
    // GF-R10: a direct leg beside a 2-layer branch
    let gf10 = route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(
                vec![
                    exact(dcl(&["wrap.near|meme.near|100"]), 0, 500, 50),
                    exact(classic(1, USDC), 1, 500, 50),
                ],
                vec![mid(USDC, 50, 60)],
            ),
            layer(vec![share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 1, 1)], vec![]),
        ],
    );
    for (name, r) in [
        ("GF-R1", gf1),
        ("GF-R2", gf2),
        ("GF-R3", plach_route()),
        ("GF-R5", gf5),
        ("GF-R6", gf6),
        ("GF-R7", split_l2(6_000, 4_000)),
        ("GF-R8 curve", curve_route()),
        ("GF-R8 Shards", shards_route()),
        ("GF-R9", two_mids()),
        ("GF-R10", gf10),
        ("GF-R11", skip()),
    ] {
        assert_eq!(code(&r), "accepted", "{name}");
    }
}

/// Each planned leg is its body re-parsed at the planned output and minimum (§1.3; part 2).
#[test]
fn route_legs_reparse_to_their_plan() {
    let p = check(&two_mids()).unwrap();
    let got: Vec<_> =
        p.legs.iter().map(|l| (l.dex.as_str(), l.token_in.as_str(), l.out.as_str(), l.min_out)).collect();
    assert_eq!(got, vec![(CL, WRAP, USDC, 60), (DCL, WRAP, USDT, 40), (DCL, USDC, X, 1), (CL, USDT, X, 1)]);
    assert_eq!(p.legs[2].pools, vec!["dcl:usdc.near|meme.near|100".to_string()]);
    assert_eq!(p.min0, vec![60, 40, 120, 80]);
    // the curve leg, the Shards legs (their quote side is the planned middle) and the Plach `near` input
    let c = check(&curve_route()).unwrap();
    assert_eq!(
        (c.legs[1].token_in.as_str(), c.legs[1].out.as_str(), c.legs[1].min_out),
        (ZEC, "apple.umbrafun.near", 1)
    );
    let s = check(&shards_route()).unwrap();
    assert_eq!((s.legs[0].out.as_str(), s.legs[0].min_out, s.legs[1].token_in.as_str()), (ZEC, 10, ZEC));
    let near = route(
        WRAP,
        1000,
        X,
        100,
        vec![layer(
            vec![exact(plach("near", "nep141:meme.near"), 0, 500, 50), exact(classic(3, X), 0, 500, 50)],
            vec![],
        )],
    );
    let n = check(&near).unwrap();
    assert_eq!(
        (n.legs[0].proof, n.legs[0].native_out, n.legs[0].near_in, n.legs[0].min_out),
        ("plach_near", 500, true, 50)
    );
}

#[test]
fn rhea_and_dcl_bodies_reparse() {
    let (w, f) = (a(WRAP), a("fees.near"));
    let hops = [RheaPathHop { pool_id: 1, token_out: a(USDC) }, RheaPathHop { pool_id: 2, token_out: a(X) }];
    let m = rhea_leg_msg(&w, &hops, 77, &f, true);
    let m_ = me();
    let ctx = msg::Ctx { self_id: &m_, wrap: &w, token_in: &w, referrer: &f };
    assert_eq!(
        msg::parse(DexKind::RheaClassic, &m, &ctx),
        Ok(msg::Swap { out_is_near: false, min_out: 77, out: X.into() })
    );
    // the whole transfer in, one action on the input, no amount_in
    assert_eq!(msg::spend(DexKind::RheaClassic, &m, WRAP, msg::Spend::Measured), Ok(0));
    assert_eq!(msg::spend(DexKind::RheaClassic, &m, WRAP, msg::Spend::Exact(5)), Ok(5));
    let v: Value = serde_json::from_str(&m).unwrap();
    assert_eq!(
        v,
        json!({"actions": [
            {"pool_id": 1, "token_in": WRAP, "token_out": USDC, "min_amount_out": "0"},
            {"pool_id": 2, "token_in": USDC, "token_out": X, "min_amount_out": "77"}],
            "referral_id": "fees.near", "skip_unwrap_near": true})
    );
    let d = dcl_leg_msg(&["usdc.near|wrap.near|100".into()], &w, 9, &f, true);
    let usdc = a(USDC);
    let ctx = msg::Ctx { self_id: &m_, wrap: &w, token_in: &usdc, referrer: &f };
    assert_eq!(
        msg::parse(DexKind::RheaDcl, &d, &ctx),
        Ok(msg::Swap { out_is_near: true, min_out: 9, out: WRAP.into() })
    );
    // the body builder with skip set; `lower` clears it for a leg paying token_out = wrap.near (lower_near_out_skip_false)
    assert!(msg::pays_wnear(DexKind::RheaDcl, &d, &w), "skip_unwrap_near: a NEAR output arrives as wNEAR");
}

// ======================= part 2: refused in Op::Chain =======================

#[test]
fn rhea_typed_legs_refused_in_a_chain() {
    let (m, w, al, f) = (me(), a(WRAP), allow(), a("fees.near"));
    let e = Env { me: &m, wrap: &w, allow: &al, referrer: &f, fee_bps: 100, now_ns: T0 };
    let c = Chain {
        leg1: classic(6065, ZEC),
        leg2: dcl(&["zec.omft.near|meme.near|100"]),
        q: a(ZEC),
        min_mid: U128(100),
        max_mid: U128(110),
        min_final: U128(50),
    };
    assert_eq!(check_chain(&e, &c, false, None), Err(E_CHAIN_LEG), "a RheaSwap leg 1");
    for l in [classic(1, X), dcl(&["zec.omft.near|meme.near|100"])] {
        assert_eq!(leg_info(&e, &l, false), Err(E_CHAIN_LEG));
        assert_eq!(leg_info(&e, &l, true), Err(E_CHAIN_LEG));
    }
    // through execute: a Chain with a DclSwap leg 2 is refused, nothing scheduled
    let mut acc = new_account();
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, MOCK_PREPAID_TGAS);
    let mut ch = c.clone();
    ch.leg1 = ChainLeg::FtTransferCall {
        token: a(WRAP),
        receiver_id: a(CL),
        amount: U128(NEAR),
        msg: rhea_msg(WRAP, ZEC, 100),
        gas: U64(G),
    };
    let ops = vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut acc, ops, "c1", 2 * NEAR))), E_CHAIN_LEG);
    assert!(get_created_receipts().is_empty());
}

// ======================= part 1: Op::Route decodes, is refused, sends nothing =======================

/// §1.1 last paragraph: the op's helpers (it reads the config, names venues, lists no intents route).
#[test]
fn route_op_helpers() {
    let op = Op::Route(Box::new(two_mids()));
    assert!(op.needs_config());
    assert!(op.names_venue());
    assert!(!op.lists_route());
}

#[test]
fn route_op_decodes() {
    let j = json!({"Route": {"token_in": WRAP, "amount": "1000", "token_out": X, "min_final": "200", "layers": [
        {"legs": [
            {"leg": {"RheaSwap": {"dex": CL, "hops": [{"pool_id": 1, "token_out": USDC}], "gas": G.to_string()}},
             "from": 0, "to": 1, "input": {"Exact": {"amount": "600", "min_out": "60"}}},
            {"leg": {"DclSwap": {"dex": DCL, "pool_ids": ["wrap.near|usdt.near|100"], "gas": G.to_string()}},
             "from": 0, "to": 2, "input": {"Exact": {"amount": "400", "min_out": "40"}}}],
         "mids": [{"token": USDC, "min_mid": "60", "max_mid": "70"}, {"token": USDT, "min_mid": "40", "max_mid": "50"}]},
        {"legs": [
            {"leg": {"DclSwap": {"dex": DCL, "pool_ids": ["usdc.near|meme.near|100"], "gas": G.to_string()}},
             "from": 1, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "2", "per": "1"}}}},
            {"leg": {"RheaSwap": {"dex": CL, "hops": [{"pool_id": 2, "token_out": X}], "gas": G.to_string()}},
             "from": 2, "to": 0, "input": {"Share": {"bps": 10000, "rate": {"out": "2", "per": "1"}}}}]}]}});
    let op: Op = serde_json::from_value(j).unwrap();
    assert!(matches!(&op, Op::Route(r) if **r == two_mids()));
    // deny_unknown_fields on every new type
    let bad = json!({"Route": {"token_in": WRAP, "amount": "1", "token_out": X, "min_final": "1", "layers": [], "tail": 1}});
    assert!(serde_json::from_value::<Op>(bad).is_err());
}

/// B3: a route with middles is built; what `run` refuses before anything moves: C70-85 (its middles and token_out
/// unregistered in the execute), check_route (§2.1 step 1), the one swap and the last op, and an order fire.
#[test]
fn route_refusals_before_anything_moves() {
    let mut c = new_account();
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, MOCK_PREPAID_TGAS);
    let ops = vec![Op::NearDeposit { amount: U128(1000) }, Op::Route(Box::new(two_mids()))];
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, ops, "r1", NEAR))),
        crate::fires::E_OUTPUT_STORAGE
    );
    assert!(get_created_receipts().is_empty(), "nothing is sent");
    // check_route runs first (§2.1 step 1)
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, MOCK_PREPAID_TGAS);
    let bad = with(two_mids(), |r| r.amount = U128(1001));
    let ops = vec![Op::Route(Box::new(bad))];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, ops, "r2", NEAR))), E_ROUTE_AMOUNT);
    // the one swap, and the last op
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, MOCK_PREPAID_TGAS);
    let ops = vec![Op::Route(Box::new(two_mids())), Op::NearDeposit { amount: U128(1) }];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, ops, "r3", NEAR))), "E_BAD_OP");
    // an order fire never carries one (route orders are a later slice)
    let id = place_buy(&mut c, NEAR, 5);
    let ops = vec![Op::Route(Box::new(two_mids()))];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec_order(&mut c, id, ops))), "E_ORDER_OPS");
    assert!(get_created_receipts().is_empty());
}

// ======================= part 4: split, min_for, φ and the scaled bounds (§2.4) =======================

#[test]
fn split_sums_exactly_and_gives_the_rest_to_the_largest() {
    // mutant 4: the remainder goes to the largest bps, not the first leg
    assert_eq!(split(7, &[3_000, 7_000]), Some(vec![2, 5]));
    assert_eq!(split(7, &[7_000, 3_000]), Some(vec![5, 2]));
    // the first such on a tie
    assert_eq!(split(5, &[5_000, 5_000]), Some(vec![3, 2]));
    assert_eq!(split(10, &[3_333, 3_334, 3_333]), Some(vec![3, 4, 3]));
    assert_eq!(split(11, &[3_334, 3_333, 3_333]), Some(vec![5, 3, 3]));
    assert_eq!(split(100, &[10_000]), Some(vec![100]));
    // a 0 amount is dust (the middle is held)
    assert_eq!(split(1, &[5_000, 5_000]), None);
    assert_eq!(split(0, &[10_000]), None);
    assert_eq!(split(9_999, &[1, 9_999]), None);
    assert_eq!(split(10_000, &[1, 9_999]), Some(vec![1, 9_999]));
    // u128 edges: 256-bit products, the parts sum to the input exactly
    for (x, bps) in [
        (u128::MAX, vec![1u16, 9_999]),
        (u128::MAX, vec![5_000, 5_000]),
        (u128::MAX - 1, vec![3_333, 3_333, 3_334]),
    ] {
        let s = split(x, &bps).unwrap();
        assert_eq!(s.iter().try_fold(0u128, |a, b| a.checked_add(*b)), Some(x), "{x} {bps:?}");
    }
    assert_eq!(split(u128::MAX, &[1, 9_999]).unwrap()[0], u128::MAX / 10_000);
}

#[test]
fn leg_minimum_rounds_up_at_the_u128_edge() {
    let r = |out: u128, per: u128| ChainRate { out: U128(out), per: U128(per) };
    // mutant 3: ceil, never floor
    assert_eq!(r(1, 3).min_for(10), 4);
    assert_eq!(r(2, 3).min_for(3), 2);
    assert_eq!(r(1, 1).min_for(7), 7);
    // the product is 256-bit; a quotient past u128 is u128::MAX (a bound is never truncated to a smaller one)
    assert_eq!(r(u128::MAX, 1).min_for(2), u128::MAX);
    assert_eq!(r(u128::MAX, u128::MAX).min_for(u128::MAX), u128::MAX);
    assert_eq!(r(u128::MAX - 1, u128::MAX).min_for(u128::MAX), u128::MAX - 1);
    assert_eq!(r(1, u128::MAX).min_for(u128::MAX), 1);
    assert_eq!(r(1, u128::MAX).min_for(1), 1, "ceil of a tiny product is 1");
    assert_eq!(r(2, 3).min_for(u128::MAX), u128::MAX / 3 * 2);
    assert_eq!(r(u128::MAX / 2, u128::MAX).min_for(u128::MAX - 1), u128::MAX / 2);
    // a share leg's planned minimum (min⁰) uses the same rule
    let p = check(&curve_route()).unwrap();
    assert_eq!(p.min0[1], 50);
    let odd = with(curve_route(), |r| {
        r.layers[1].legs[0].input =
            LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(1), per: U128(3) } }
    });
    assert_eq!(min0(&odd)[1], 34, "ceil(100 / 3)");
}

/// An exact fraction p / q for the reference (small values only).
#[derive(Clone, Copy, Debug)]
struct Q(u128, u128);

fn gcd(a: u128, b: u128) -> u128 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

impl Q {
    fn red(self) -> Q {
        let g = gcd(self.0, self.1).max(1);
        Q(self.0 / g, self.1 / g)
    }
    fn mul(self, o: Q) -> Q {
        Q(self.0 * o.0, self.1 * o.1).red()
    }
    fn add(self, o: Q) -> Q {
        Q(self.0 * o.1 + o.0 * self.1, self.1 * o.1).red()
    }
    /// ⌈bound × self⌉, the exact pro-rata bound.
    fn of(self, bound: u128) -> u128 {
        mul_div_ceil(bound, self.0, self.1)
    }
}

/// The exact flow of `r`, as `flow` defines it, in fractions: the reference the rounded φ must never be below.
fn exact_flow(r: &RouteOp, ran: &[Option<(u128, u128)>], held: &[bool]) -> (Vec<Q>, Q) {
    let m0 = min0(r);
    let legs: Vec<&RouteLeg> = r.layers.iter().flat_map(|l| l.legs.iter()).collect();
    let mut phi = vec![Q(0, 1); legs.len()];
    let mut mids = vec![Q(0, 1); held.len()];
    let into = |d: u8, phi: &[Q]| {
        let total: u128 = legs.iter().zip(&m0).filter(|(l, _)| l.to == d).map(|(_, w)| *w).sum();
        legs.iter()
            .enumerate()
            .filter(|(_, l)| l.to == d)
            .fold(Q(0, 1), |s, (i, _)| s.add(phi[i].mul(Q(m0[i], total))))
    };
    let (mut i, mut m) = (0, 0);
    for (k, layer) in r.layers.iter().enumerate() {
        for l in &layer.legs {
            let src = if k == 0 { Q(1, 1) } else { mids[usize::from(l.from) - 1] };
            phi[i] = ran[i].map_or(Q(0, 1), |(u, a)| src.mul(Q(u, a)));
            i += 1;
        }
        for _ in &layer.mids {
            mids[m] = if held[m] { Q(0, 1) } else { into(m as u8 + 1, &phi) };
            m += 1;
        }
    }
    (mids, into(0, &phi))
}

#[test]
fn phi_rounds_up() {
    // mutant 24: 1/3 at 1e18 is 333…334, never 333…333
    assert_eq!(frac(ONE, 1, 3), 333_333_333_333_333_334);
    assert_eq!(frac(ONE, 2, 3), 666_666_666_666_666_667);
    assert_eq!(frac(ONE, 3, 3), ONE);
    assert_eq!(frac(ONE, 0, 3), 0);
    assert_eq!(frac(ONE, 5, 0), 0, "a leg with no amount carries nothing");
    assert_eq!(join(&[(ONE, 1), (0, 2)]), 333_333_333_333_333_334);
    assert_eq!(scaled(3, 333_333_333_333_333_334), 2);
    assert_eq!(scaled(30_000_000_000_000_000_000, frac(ONE, 1, 3)), 10_000_000_000_000_000_020);
}

/// A full flow keeps the user's bounds exactly: three producers fully used sum, rounded up, to 1e18 + 2, capped at 1e18.
#[test]
fn phi_full_flow_keeps_the_bounds() {
    let r = route(
        WRAP,
        3,
        X,
        3,
        vec![layer(
            vec![exact(classic(1, X), 0, 1, 1), exact(classic(2, X), 0, 1, 1), exact(classic(3, X), 0, 1, 1)],
            vec![],
        )],
    );
    assert_eq!(code(&r), "accepted");
    let f = flow(&r, &min0(&r), &[Some((1, 1)); 3], &[]);
    assert_eq!(f.out, ONE);
    assert_eq!(scaled(r.min_final.0, f.out), 3);
    let f = flow(
        &two_mids(),
        &min0(&two_mids()),
        &[Some((600, 600)), Some((400, 400)), Some((60, 60)), Some((40, 40))],
        &[false, false],
    );
    assert_eq!((f.mids.clone(), f.out), (vec![ONE, ONE], ONE));
    assert_eq!(scaled(200, f.out), 200);
}

#[test]
fn phi_straight_line_is_used_over_input() {
    let r = with(curve_route(), |r| r.min_final = U128(30_000_000_000_000_000_000));
    let ran = [Some((2, 3)), Some((5, 7))];
    let f = flow(&r, &min0(&r), &ran, &[false]);
    // min_final × used1/amount × used2/credited, rounded up at each step
    assert_eq!(f.legs[0], frac(ONE, 2, 3));
    assert_eq!(f.out, frac(frac(ONE, 2, 3), 5, 7));
    assert!(scaled(r.min_final.0, f.out) >= Q(2, 3).mul(Q(5, 7)).of(r.min_final.0));
    assert_eq!(f.mids[0], f.legs[0], "one producer: the middle is its leg");
}

/// Never below the exact pro rata, at 1-4 layers with 1-3 middles per layer, a direct leg and a skip-layer middle;
/// a held middle sets its branch to 0 and the others go on.
#[test]
fn phi_never_below_pro_rata() {
    let three = route(
        WRAP,
        900,
        X,
        150,
        vec![
            layer(
                vec![
                    exact(classic(1, USDC), 1, 300, 30),
                    exact(dcl(&["wrap.near|usdt.near|100"]), 2, 300, 50),
                    exact(classic(2, ZEC), 3, 300, 70),
                ],
                vec![mid(USDC, 30, 40), mid(USDT, 50, 60), mid(ZEC, 70, 80)],
            ),
            layer(
                vec![
                    share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 1, 1),
                    share(classic(3, X), 2, 0, 10_000, 1, 1),
                    share(dcl(&["zec.omft.near|meme.near|100"]), 3, 0, 10_000, 1, 1),
                ],
                vec![],
            ),
        ],
    );
    let four = route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(
                vec![
                    exact(classic(1, USDC), 1, 700, 70),
                    exact(dcl(&["wrap.near|meme.near|100"]), 0, 300, 30),
                ],
                vec![mid(USDC, 70, 80)],
            ),
            layer(
                vec![share(dcl(&["usdc.near|usdt.near|100"]), 1, 2, 10_000, 1, 1)],
                vec![mid(USDT, 70, 80)],
            ),
            layer(vec![share(classic(2, ZEC), 2, 3, 10_000, 1, 1)], vec![mid(ZEC, 70, 80)]),
            layer(vec![share(dcl(&["zec.omft.near|meme.near|100"]), 3, 0, 10_000, 1, 1)], vec![]),
        ],
    );
    let gf10 = route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(
                vec![
                    exact(dcl(&["wrap.near|meme.near|100"]), 0, 500, 50),
                    exact(classic(1, USDC), 1, 500, 50),
                ],
                vec![mid(USDC, 50, 60)],
            ),
            layer(vec![share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 1, 1)], vec![]),
        ],
    );
    let big: u128 = 30_000_000_000_000_000_000;
    type Ran = Vec<Option<(u128, u128)>>;
    let cases: Vec<(RouteOp, Ran, Vec<bool>)> = vec![
        (curve_route(), vec![Some((1, 3)), Some((2, 3))], vec![false]),
        (split_l2(6_000, 4_000), vec![Some((5, 7)), Some((1, 3)), Some((2, 3))], vec![false]),
        (two_mids(), vec![Some((1, 3)), Some((2, 7)), Some((3, 5)), Some((1, 9))], vec![false, false]),
        (two_mids(), vec![Some((1, 3)), Some((2, 7)), None, Some((1, 9))], vec![false, false]),
        (two_mids(), vec![Some((1, 3)), Some((2, 7)), None, Some((1, 9))], vec![true, false]),
        (
            three,
            vec![Some((1, 3)), Some((2, 3)), Some((5, 7)), Some((1, 2)), Some((3, 4)), Some((6, 7))],
            vec![false, false, false],
        ),
        (
            skip(),
            vec![Some((1, 3)), Some((4, 7)), Some((2, 3)), Some((5, 6)), Some((1, 3))],
            vec![false, false, false],
        ),
        (
            four,
            vec![Some((2, 3)), Some((1, 3)), Some((5, 7)), Some((3, 4)), Some((1, 6))],
            vec![false, false, false],
        ),
        (gf10, vec![Some((1, 1)), Some((1, 3)), Some((2, 3))], vec![false]),
    ];
    for (i, (r, ran, held)) in cases.into_iter().enumerate() {
        assert_eq!(code(&r), "accepted", "case {i}");
        let f = flow(&r, &min0(&r), &ran, &held);
        let (mids, out) = exact_flow(&r, &ran, &held);
        let bounds: Vec<u128> = r.layers.iter().flat_map(|l| l.mids.iter()).map(|_| big).collect();
        for (m, (phi, q)) in f.mids.iter().zip(&mids).enumerate() {
            assert!(scaled(bounds[m], *phi) >= q.of(bounds[m]), "case {i} middle {}: {phi}", m + 1);
            assert!(*phi <= ONE);
        }
        assert!(scaled(big, f.out) >= out.of(big), "case {i} out: {} < {}", scaled(big, f.out), out.of(big));
        assert!(f.out <= ONE, "case {i}");
    }
    // a held middle carries 0 down its branch; the other branch goes on
    let f = flow(
        &two_mids(),
        &min0(&two_mids()),
        &[Some((1, 1)), Some((1, 1)), Some((1, 1)), Some((1, 1))],
        &[true, false],
    );
    assert_eq!(f.mids, vec![0, ONE]);
    assert_eq!(f.legs[2], 0, "USDC's consumer");
    assert_eq!(f.legs[3], ONE, "USDT's consumer");
    // USDT's weight into X is 80 / 200
    assert_eq!(f.out, mul_div_ceil(ONE, 80, 200));
    // a held skip-layer middle: only its own consumer stops
    let f = flow(&skip(), &min0(&skip()), &[Some((1, 1)); 5], &[true, false, false]);
    assert_eq!((f.legs[3], f.legs[4]), (ONE, 0));
}

// ======================= slice B, B0: slice A leftovers (docs/contracts/c70-42-slice-b-plan.md §0) =======================

/// `two_mids` with USDC (middle 1, `min_mid`) split 5,000 / 5,000 over two DCL legs on their own pools; USDT's leg
/// alone covers `min_final` 80, so rule 14's sums hold whatever USDC's legs plan.
fn usdc_halves(min_mid: u128) -> RouteOp {
    with(two_mids(), |r| {
        r.min_final = U128(80);
        r.layers[0].mids[0].min_mid = U128(min_mid);
        r.layers[1].legs[0] = share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 5_000, 2, 1);
        r.layers[1].legs.push(share(dcl(&["usdc.near|meme.near|400"]), 1, 0, 5_000, 2, 1));
    })
}

/// L1, rule 14b (CTO ruling Q2): min_mid 1 at bps 5,000 plans each share leg's min⁰ = min_for(floor(1 × 5,000 /
/// 10,000)) = 0. Such a leg has weight 0 in `join`, so its flow alone would scale the route's bound to 0: refused.
#[test]
fn route_min0_zero_refused() {
    // the control: min_mid 2 plans min⁰ = min_for(1) = 2 per half
    let p = check(&usdc_halves(2)).unwrap();
    assert_eq!(p.min0, vec![60, 40, 2, 80, 2]);
    assert_eq!(code(&usdc_halves(1)), E_ROUTE_SHARE);
}

/// L1: `join` over producers whose weights sum to 0 fails closed: ONE (the full bound), never 0.
#[test]
fn join_zero_total_is_one() {
    assert_eq!(join(&[(ONE, 0)]), ONE);
    assert_eq!(join(&[(0, 0), (ONE / 2, 0)]), ONE);
    // a non-zero total is unchanged
    assert_eq!(join(&[(ONE, 1), (0, 2)]), 333_333_333_333_333_334);
}

/// The DCL parser (every raw DCL message: device execute, order fires, Chain legs, continuations) on `pools` for an
/// input `tin` paying `out`.
fn dcl_parse(tin: &str, pools: &[&str], out: &str) -> Result<msg::Swap, &'static str> {
    let (m_, w, f, t) = (me(), a(WRAP), a("fees.near"), a(tin));
    let pools: Vec<String> = pools.iter().map(|p| p.to_string()).collect();
    let d = dcl_leg_msg(&pools, &a(out), 5, &f, true);
    msg::parse(DexKind::RheaDcl, &d, &msg::Ctx { self_id: &m_, wrap: &w, token_in: &t, referrer: &f })
}

/// `two_mids` with its NEAR -> USDT leg (layer 1, DCL) on `pools`.
fn usdt_leg_on(pools: &[&str]) -> RouteOp {
    with(two_mids(), |r| r.layers[0].legs[1].leg = dcl(pools))
}

/// L3: a DCL path's first pool holds its input (parser and rule 9).
#[test]
fn dcl_path_first_pool() {
    assert!(dcl_parse(WRAP, &["wrap.near|usdt.near|100"], USDT).is_ok());
    assert_eq!(dcl_parse(WRAP, &["zec.omft.near|usdt.near|100"], USDT), Err(msg::E_BAD_MSG));
    assert_eq!(code(&usdt_leg_on(&["zec.omft.near|usdt.near|100"])), msg::E_BAD_MSG);
}

/// L3: each pool holds the token the one before it paid (the path is walked: input, then each pool's other token).
#[test]
fn dcl_path_broken() {
    // walked in either token order: wrap -> zec -> usdt
    let ok = ["wrap.near|zec.omft.near|100", "usdt.near|zec.omft.near|100"];
    assert!(dcl_parse(WRAP, &ok, USDT).is_ok());
    assert_eq!(code(&usdt_leg_on(&ok)), "accepted");
    let broken = ["wrap.near|zec.omft.near|100", "aurora|usdt.near|100"];
    assert_eq!(dcl_parse(WRAP, &broken, USDT), Err(msg::E_BAD_MSG));
    assert_eq!(code(&usdt_leg_on(&broken)), msg::E_BAD_MSG);
    // the two pools share a token, but the first pays usdc, which the second does not hold
    assert_eq!(
        dcl_parse(WRAP, &["wrap.near|usdc.near|100", "wrap.near|usdt.near|100"], USDT),
        Err(msg::E_BAD_MSG)
    );
    // a pool id that names no pair
    assert_eq!(dcl_parse(WRAP, &["p"], USDT), Err(msg::E_BAD_MSG));
}

/// L3: the walk ends on the output token (the last pool pays it).
#[test]
fn dcl_path_last_pool() {
    let last = ["wrap.near|zec.omft.near|100", "zec.omft.near|aurora|100"];
    assert_eq!(dcl_parse(WRAP, &last, USDT), Err(msg::E_BAD_MSG));
    assert_eq!(code(&usdt_leg_on(&last)), msg::E_BAD_MSG);
    assert_eq!(dcl_parse(WRAP, &["wrap.near|zec.omft.near|100"], USDT), Err(msg::E_BAD_MSG));
}

// ======================= slice B, B1: the leg builders (plan §5 B1, spec §2.3 step 11) =======================

/// `f` with the route tests' Env (the allow table, wrap.near, referrer fees.near).
fn in_env<T>(f: impl FnOnce(&Env) -> T) -> T {
    let (m, w, al, r) = (me(), a(WRAP), allow(), a("fees.near"));
    f(&Env { me: &m, wrap: &w, allow: &al, referrer: &r, fee_bps: 100, now_ns: T0 })
}

/// `lower` of `leg` for `amount` of `tin` paying `tout` at minimum `min`.
fn lowered(leg: &ChainLeg, layer1: bool, tin: &str, tout: &str, amount: u128, min: u128) -> ChainLeg {
    in_env(|e| lower(e, leg, layer1, &a(tin), &a(tout), amount, min)).unwrap()
}

/// A lowered Rhea / DCL leg: the ft_transfer_call it sends (token, receiver, amount, gas) and its msg as JSON.
fn transfer(l: &ChainLeg) -> ((String, String, u128, u64), Value) {
    let ChainLeg::FtTransferCall { token, receiver_id, amount, msg: m, gas } = l else { panic!("{l:?}") };
    ((token.to_string(), receiver_id.to_string(), amount.0, gas.0), serde_json::from_str(m).unwrap())
}

fn rhea2() -> ChainLeg {
    ChainLeg::RheaSwap {
        dex: a(CL),
        hops: vec![
            RheaPathHop { pool_id: 1, token_out: a(USDC) },
            RheaPathHop { pool_id: 2, token_out: a(X) },
        ],
        gas: U64(G),
    }
}

/// A typed Rhea classic leg is sent as `tin.ft_transfer_call{dex, amount, msg}`: the first action spends the whole
/// transfer (no amount_in), only the last carries the minimum; it re-parses (`leg_info`, Exact spend) to its plan.
#[test]
fn lower_rhea_matches_msg() {
    let l = lowered(&rhea2(), true, WRAP, X, 600, 60);
    let (call, m) = transfer(&l);
    assert_eq!(call, (WRAP.into(), CL.into(), 600, G));
    assert_eq!(
        m,
        json!({"actions": [
            {"pool_id": 1, "token_in": WRAP, "token_out": USDC, "min_amount_out": "0"},
            {"pool_id": 2, "token_in": USDC, "token_out": X, "min_amount_out": "60"}],
            "referral_id": "fees.near", "skip_unwrap_near": true})
    );
    let li = in_env(|e| leg_info(e, &l, false)).unwrap();
    assert_eq!((li.token_in.as_str(), li.out.as_str(), li.min_out, li.amount), (WRAP, X, 60, 600));
}

/// A typed DCL leg is sent as `tin.ft_transfer_call{dex, amount, msg}` paying the leg's destination.
#[test]
fn lower_dcl_matches_msg() {
    let l = lowered(&dcl(&["wrap.near|usdt.near|100"]), true, WRAP, USDT, 400, 40);
    let (call, m) = transfer(&l);
    assert_eq!(call, (WRAP.into(), DCL.into(), 400, G));
    assert_eq!(
        m,
        json!({"Swap": {"pool_ids": ["wrap.near|usdt.near|100"], "output_token": USDT, "min_output_amount": "40",
            "skip_unwrap_near": true, "referral_id": "fees.near"}})
    );
    let li = in_env(|e| leg_info(e, &l, false)).unwrap();
    assert_eq!((li.token_in.as_str(), li.out.as_str(), li.min_out), (WRAP, USDT, 40));
}

/// A layer 1 Plach leg spending `near` is sent as `deposit_near` with the NEAR attached (`PlachDepositNear`, its body
/// built for the amount); a `nep141:` Plach leg stays a typed `PlachSwap` with its minimum written.
#[test]
fn lower_plach_near() {
    let leg = plach("near", "nep141:meme.near");
    let l = lowered(&leg, true, WRAP, X, 500, 50);
    let ChainLeg::PlachSwap { swaps, .. } = &leg else { unreachable!() };
    let body = crate::chain::plach_leg_msg(swaps, 500, 50);
    assert_eq!(l, ChainLeg::PlachDepositNear { dex: a(PL), amount: U128(500), msg: body, gas: U64(G) });
    let li = in_env(|e| leg_info(e, &l, false)).unwrap();
    assert_eq!(
        (li.out.as_str(), li.min_out, li.proof, li.native_out, li.near_in),
        (X, 50, "plach_near", 500, true)
    );
    let tok = plach("nep141:usdc.near", "nep141:meme.near");
    let l = lowered(&tok, false, USDC, X, 700, 70);
    let ChainLeg::PlachSwap { swaps, .. } = &tok else { unreachable!() };
    assert_eq!(l, ChainLeg::PlachSwap { dex: a(PL), swaps: swaps.clone(), min_out: U128(70), gas: U64(G) });
}

/// A share leg's body carries its amount and the caller's `rate.min_for(amount)` (ceil): curve, Shards buy (paid by
/// the transfer, its amount field 0 as `leg_info` reads a measured buy), Plach.
#[test]
fn lower_share_min_from_rate() {
    let rate = ChainRate { out: U128(1), per: U128(2) };
    let min = rate.min_for(1001);
    assert_eq!(min, 501);
    let cb = curve("apple.umbrafun.near", None, Some(ZEC));
    let l = lowered(&ChainLeg::CurveBuy(cb.clone()), false, ZEC, "apple.umbrafun.near", 1001, min);
    assert_eq!(l, ChainLeg::CurveBuy(CurveTrade { amount: U128(1001), min_out: U128(501), ..cb }));
    let bb = a("bb.factory.shardsmarket.near");
    let sb =
        ChainLeg::ShardsBuy { token: bb.clone(), amount: U128(0), min_out: U128(0), gas: U64(60 * TGAS) };
    let l = lowered(&sb, false, ZEC, bb.as_str(), 1001, min);
    assert_eq!(
        l,
        ChainLeg::ShardsBuy { token: bb, amount: U128(0), min_out: U128(501), gas: U64(60 * TGAS) }
    );
    let aa = a("aa.factory.shardsmarket.near");
    let ss =
        ChainLeg::ShardsSell { token: aa.clone(), amount: U128(0), min_out: U128(0), gas: U64(60 * TGAS) };
    let l = lowered(&ss, true, aa.as_str(), ZEC, 1000, 10);
    assert_eq!(
        l,
        ChainLeg::ShardsSell { token: aa, amount: U128(1000), min_out: U128(10), gas: U64(60 * TGAS) }
    );
}

/// B1 ruling pin: a lowered Shards buy keeps amount 0. `leg_info` reads a Shards buy as a measured leg (chain/mod.rs:545,
/// `if leg2 && amount.0 != 0` -> E_CHAIN_LEG2_AMOUNT), and `leg_promise` pays it with the transfer amount it is given.
#[test]
fn lower_shards_buy_amount_zero() {
    let bb = a("bb.factory.shardsmarket.near");
    let sb =
        ChainLeg::ShardsBuy { token: bb.clone(), amount: U128(0), min_out: U128(0), gas: U64(60 * TGAS) };
    let l = lowered(&sb, false, ZEC, bb.as_str(), 1001, 501);
    assert!(matches!(l, ChainLeg::ShardsBuy { amount: U128(0), .. }));
    assert_eq!(in_env(|e| leg_info(e, &l, true)).map(|li| li.min_out), Ok(501));
    let written =
        ChainLeg::ShardsBuy { token: bb, amount: U128(1001), min_out: U128(501), gas: U64(60 * TGAS) };
    assert_eq!(in_env(|e| leg_info(e, &written, true)), Err(crate::chain::E_CHAIN_LEG2_AMOUNT));
}

/// End state 5: a Rhea / DCL leg paying token_out = wrap.near pays native NEAR (`skip_unwrap_near: false`).
#[test]
fn lower_near_out_skip_false() {
    let classic_near = ChainLeg::RheaSwap {
        dex: a(CL),
        hops: vec![RheaPathHop { pool_id: 7, token_out: a(WRAP) }],
        gas: U64(G),
    };
    let (_, m) = transfer(&lowered(&classic_near, false, USDC, WRAP, 100, 10));
    assert_eq!(m["skip_unwrap_near"], json!(false));
    let (_, m) = transfer(&lowered(&dcl(&["usdc.near|wrap.near|100"]), false, USDC, WRAP, 100, 10));
    assert_eq!(m["Swap"]["skip_unwrap_near"], json!(false));
    let d = m.to_string();
    let (w, f, me_) = (a(WRAP), a("fees.near"), me());
    let usdc = a(USDC);
    let ctx = msg::Ctx { self_id: &me_, wrap: &w, token_in: &usdc, referrer: &f };
    assert_eq!(msg::parse(DexKind::RheaDcl, &d, &ctx).map(|s| s.out_is_near), Ok(true));
    assert!(!msg::pays_wnear(DexKind::RheaDcl, &d, &w), "native NEAR arrives, no wNEAR left");
}

/// A leg paying a middle (or a token_out that is not NEAR) keeps `skip_unwrap_near: true`.
#[test]
fn lower_mid_out_skip_true() {
    let (_, m) = transfer(&lowered(&classic(1, USDC), true, WRAP, USDC, 600, 60));
    assert_eq!(m["skip_unwrap_near"], json!(true));
    let (_, m) = transfer(&lowered(&dcl(&["usdc.near|meme.near|100"]), false, USDC, X, 100, 10));
    assert_eq!(m["Swap"]["skip_unwrap_near"], json!(true));
}

// ======================= slice B, B2: one-layer routes end to end on a device =======================
// docs/contracts/c70-42-slice-b-plan.md §5 B2 and the CTO's B2 rulings (26 Nov 18:2xZ): rule 15, the run arm,
// `dispatch_route` (no middles), `on_route_settled`, the spec §4.1 fee, the U1 cap, the `<rid>:*` id check.

/// An account whose table is this file's `allow()` and `extra`.
fn route_account(extra: Vec<Dex>) -> TradingAccount {
    let mut all = allow();
    all.extend(extra);
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        all,
        a(WRAP),
        None,
        None,
        None,
    )
}

fn device_at(now: u64) {
    ctx_gas(me().as_str(), 0, 10 * NEAR, now, MOCK_PREPAID_TGAS);
}

/// GF-R1's shape: `tin` -> `tout`, a classic leg (pool 1) and a DCL leg (`pool`), `a1` + `a2` in, at least `m1` + `m2`.
fn split2(tin: &str, tout: &str, pool: &str, (a1, m1): (u128, u128), (a2, m2): (u128, u128)) -> RouteOp {
    route(
        tin,
        a1 + a2,
        tout,
        m1 + m2,
        vec![layer(vec![exact(classic(1, tout), 0, a1, m1), exact(dcl(&[pool]), 0, a2, m2)], vec![])],
    )
}

fn buy_split() -> RouteOp {
    split2(WRAP, X, "wrap.near|meme.near|100", (600, 60), (400, 40))
}

fn buy_ops(r: RouteOp, wrap: u128) -> Vec<Op> {
    vec![
        Op::NearDeposit { amount: U128(wrap) },
        Op::StorageDeposit { token: a(X), amount: U128(0) },
        Op::Route(Box::new(r)),
    ]
}

/// The st of the `on_route_settled` the execute scheduled, and that callback's gas.
fn route_st() -> (Value, u64) {
    let rs = get_created_receipts();
    let r = rs
        .iter()
        .rev()
        .find(|r| {
            r.receiver_id == me()
                && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == b"on_route_settled")
        })
        .unwrap_or_else(|| panic!("no on_route_settled in {rs:?}"));
    match &r.actions[0] {
        MockAction::FunctionCallWeight { args, prepaid_gas, .. } => {
            let st: crate::chain::exec::RouteSt = near_sdk::borsh::from_slice(args).unwrap();
            (serde_json::to_value(st).unwrap(), prepaid_gas.as_gas())
        }
        _ => unreachable!(),
    }
}

/// `on_route_settled(st)` with the legs' results, the account holding `balance`.
fn route_settle(c: &mut TradingAccount, st: Value, results: Vec<PromiseResult>, balance: u128) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(T0 + 10)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results
    );
    c.on_route_settled(serde_json::from_value(st).unwrap());
}

fn events_of(name: &str) -> Vec<Value> {
    get_logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// The settle's (used, fee, spend_returned).
fn settled() -> (u128, u128, u128) {
    let s = events_of("settled");
    assert_eq!(s.len(), 1, "{:?}", get_logs());
    let n = |k: &str| s[0][k].as_str().unwrap().parse::<u128>().unwrap();
    (n("used"), n("fee"), n("spend_returned"))
}

/// The wNEAR the settle unwraps (wrap.near `near_withdraw` calls).
fn unwrapped() -> u128 {
    calls()
        .iter()
        .filter(|(r, m, ..)| r == &a(WRAP) && m == "near_withdraw")
        .map(|(_, _, j, ..)| j["amount"].as_str().unwrap().parse::<u128>().unwrap())
        .sum()
}

fn ok_u(v: u128) -> PromiseResult {
    PromiseResult::Successful(format!("\"{v}\"").into_bytes())
}

/// Rule 15 (§5.1, B2): a route whose total passes the Chain's 940 ceiling (`MAX_CHAIN_GAS`) is refused E_GAS before
/// anything moves; the same shape a little lighter is accepted. Four classic legs of one layer: at 215 TGas each the
/// route fits, at 225 (each within classic's 250 ceiling) it does not.
#[test]
fn route_rule15_over_940() {
    let at = |tg: u64| {
        let legs = (1..=4u64)
            .map(|p| {
                let leg = ChainLeg::RheaSwap {
                    dex: a(CL),
                    hops: vec![RheaPathHop { pool_id: p, token_out: a(X) }],
                    gas: U64(tg * TGAS),
                };
                exact(leg, 0, 250, 25)
            })
            .collect();
        route(WRAP, 1000, X, 100, vec![layer(legs, vec![])])
    };
    assert_eq!(code(&at(215)), "accepted");
    assert_eq!(code(&at(225)), "E_GAS");
    // and at run: refused, nothing sent
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, buy_ops(at(225), 1000), "g1", NEAR))),
        "E_GAS"
    );
    assert!(get_created_receipts().is_empty());
}

/// Spec §4.2 rows 2 and 4 (a buy): the legs go out from the execute, one `on_route_settled` after all of them. A
/// partial fill settles on what the legs used: the fee pro rata on the NEAR used, the rest of the spend returned,
/// `route_done` carrying Σ the filled legs' minimums. Every leg failing is a failed swap: no fee, the spend back, no
/// `route_done`. A non-wNEAR token_out must be registered in the same execute (C70-85).
#[test]
fn route_one_layer_settle_used() {
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    // C70-85: token_out (meme) unregistered in this execute
    let bare = vec![Op::NearDeposit { amount: U128(1000) }, Op::Route(Box::new(buy_split()))];
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, bare, "r0", NEAR))),
        crate::fires::E_OUTPUT_STORAGE
    );
    let mut n = 0;
    for (r1, r2, used, out) in [
        (ok_u(600), ok_u(400), 1000u128, 100u128),
        (ok_u(600), PromiseResult::Failed, 600, 60),
        (ok_u(300), ok_u(0), 300, 30),
        (PromiseResult::Failed, PromiseResult::Failed, 0, 0),
    ] {
        n += 1;
        device_at(T0 + n);
        let id = format!("r{n}");
        exec_raw(&mut c, buy_ops(buy_split(), 1000), &id, NEAR);
        // the legs: classic and DCL ft_transfer_calls of wNEAR, each its own amount
        let sent: Vec<(String, u128)> = calls()
            .iter()
            .filter(|(r, m, ..)| r == &a(WRAP) && m == "ft_transfer_call")
            .map(|(_, _, j, ..)| {
                (
                    j["receiver_id"].as_str().unwrap().to_string(),
                    j["amount"].as_str().unwrap().parse().unwrap(),
                )
            })
            .collect();
        assert_eq!(sent, vec![(CL.to_string(), 600), (DCL.to_string(), 400)]);
        let spent = c.get_day().spent_yocto.0;
        let (st, _) = route_st();
        route_settle(&mut c, st, vec![r1, r2], 10 * NEAR);
        let (u, fee, back) = settled();
        assert_eq!((u, fee), (used, 10 * used / 1000), "row {n}");
        assert_eq!(back, (1000 - used) + (10 - 10 * used / 1000), "row {n}");
        assert_eq!(c.get_day().spent_yocto.0, spent - back);
        let done = events_of("route_done");
        if used == 0 {
            assert!(done.is_empty(), "row 2: execute only");
        } else {
            assert_eq!(done, vec![json!({"id": id, "out": out.to_string()})]);
        }
    }
}

/// Spec §4.1 (a sell to NEAR): the fee is reserved on min_final and earned only on what reached token_out,
/// min(reserved base, Σ ⌈min_ℓ × used_ℓ / amount_ℓ⌉). The classic leg fills, the DCL leg fails: 60% of the fee.
#[test]
fn route_sell_fee_on_filled_part() {
    let mut c = route_account(vec![]);
    let r =
        split2(X, WRAP, "meme.near|wrap.near|100", (600 * NEAR, NEAR * 6 / 10), (400 * NEAR, NEAR * 4 / 10));
    for (n, (r1, r2, fee)) in [
        (ok_u(600 * NEAR), PromiseResult::Failed, NEAR / 100 * 6 / 10),
        (ok_u(600 * NEAR), ok_u(400 * NEAR), NEAR / 100),
        (ok_u(300 * NEAR), PromiseResult::Failed, NEAR / 100 * 3 / 10),
    ]
    .into_iter()
    .enumerate()
    {
        device_at(T0 + 1 + n as u64);
        exec_raw(&mut c, vec![Op::Route(Box::new(r.clone()))], &format!("s{n}"), NEAR);
        let (st, _) = route_st();
        assert_eq!(st["settle"]["fee"], json!((NEAR / 100).to_string()), "reserved on min_final");
        assert_eq!(st["settle"]["counted"], json!("0"));
        route_settle(&mut c, st, vec![r1, r2], 10 * NEAR);
        assert_eq!(settled().1, fee, "row {n}");
        assert_eq!(fee_paid(), fee, "row {n}");
    }
}

/// NEAR -> meme: a native Plach `deposit_near` leg (300) beside a wNEAR classic leg (700, the wrap of this execute).
/// Its xyk message names pool 1 (the dispatch checks the venue's programs and their messages, `programs`).
fn mixed() -> RouteOp {
    let mut p = plach("near", "nep141:meme.near");
    if let ChainLeg::PlachSwap { swaps, .. } = &mut p {
        swaps[0].message = "AQAAAA==".into();
    }
    route(
        WRAP,
        1000,
        X,
        100,
        vec![layer(vec![exact(p, 0, 300, 30), exact(classic(1, X), 0, 700, 70)], vec![])],
    )
}

/// The U1 cap (CTO ruling 1, 26 Nov 18:2xZ): the mixed route's Plach leg fails and its wNEAR leg fills: nothing is
/// unwrapped. The Plach NEAR came back as NEAR; `amount - used` (300) would turn wNEAR the account held before the
/// route into NEAR. Red with the route's `wrapped` in and the cap out.
#[test]
fn route_u1_cap_plach_near_fail() {
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    exec_raw(&mut c, buy_ops(mixed(), 700), "u1", NEAR);
    let (st, _) = route_st();
    assert_eq!(st["settle"]["wrapped"], json!("700"), "this execute's wrap is the settle's to unwrap");
    route_settle(&mut c, st, vec![PromiseResult::Failed, ok_u(700)], 10 * NEAR);
    assert_eq!(settled().0, 700);
    assert_eq!(unwrapped(), 0, "the Plach leg's NEAR came back as NEAR: no wNEAR to unwrap");
}

/// The U1 cap's other side: the wNEAR leg underfills, the Plach leg fills. The settle unwraps the wNEAR leg's own
/// unused input, never more than this execute wrapped.
#[test]
fn route_u1_mixed_wnear_underfill_unwraps_own() {
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    exec_raw(&mut c, buy_ops(mixed(), 700), "u2", NEAR);
    let (st, _) = route_st();
    route_settle(&mut c, st, vec![PromiseResult::Successful(vec![]), ok_u(500)], 10 * NEAR);
    assert_eq!(settled().0, 800);
    assert_eq!(unwrapped(), 200, "the classic leg's unused 200 wNEAR, <= wrapped 700");
}

/// §2.5: a route's holds live under `<rid>:<m>`, `<rid>:x<m>` and `<rid>:0`; a new route under a live one's id is
/// refused (`E_ROUTE_EXISTS`) before anything moves, so a client order id reused past the dedupe window never
/// overwrites a live Held record.
#[test]
fn route_rid_hold_collision() {
    let rec = |state| crate::chain::Route {
        kind: crate::chain::RouteKind::Chain,
        q: a(USDC),
        origin: a(USDC),
        deposit_address: String::new(),
        funded: U128(0),
        quote_amount: U128(0),
        q_min: U128(1),
        q_quoted: U128(1),
        slippage_bps: 0,
        fee_escrow: U128(0),
        cont: None,
        cont_deadline_ns: U64(0),
        quote_deadline_ns: U64(0),
        credited: U128(5),
        spent: U128(0),
        state,
        cont_id: U64(0),
        pending: false,
        pending_height: U64(0),
    };
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    crate::chain::save_route("h1:0", &rec(crate::chain::RouteState::Held)).unwrap();
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, buy_ops(buy_split(), 1000), "h1", NEAR))),
        "E_ROUTE_EXISTS"
    );
    assert!(get_created_receipts().is_empty());
    device_at(T0 + 2);
    exec_raw(&mut c, buy_ops(buy_split(), 1000), "h2", NEAR);
    route_st();
    // every suffix up to the route's middles (B3's), each live one refusing the id
    for (k, free) in
        [("h3:0", false), ("h3:1", false), ("h3:2", false), ("h3:x2", false), ("h3:3", true), ("h3:x3", true)]
    {
        device_at(T0 + 3);
        crate::chain::save_route(k, &rec(crate::chain::RouteState::Held)).unwrap();
        assert_eq!(crate::chain::check_route_ids("h3", 2, false).is_ok(), free, "{k}");
        crate::chain::save_route(k, &rec(crate::chain::RouteState::Done)).unwrap();
        assert!(crate::chain::check_route_ids("h3", 2, false).is_ok(), "{k} done");
    }
}

/// A relayer (24/7) fire never carries a route (route orders are slice C): `check_order_op` refuses it E_ORDER_OPS
/// (lib.rs `check_order_op`). A pin: green before B2.
#[test]
fn route_fire_refused() {
    let mut c = new_account();
    let id = place_buy(&mut c, NEAR, 5);
    let r = route(
        WRAP,
        NEAR,
        X,
        5,
        vec![layer(
            vec![
                exact(classic(1, X), 0, NEAR / 2, 3),
                exact(dcl(&["wrap.near|meme.near|100"]), 0, NEAR / 2, 2),
            ],
            vec![],
        )],
    );
    let ops = vec![Op::StorageDeposit { token: a(X), amount: U128(0) }, Op::Route(Box::new(r))];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec_order(&mut c, id, ops))), "E_ORDER_OPS");
    assert!(get_created_receipts().is_empty());
}

const RS: &str = "revshare-launch.near";

/// B4: the RevShare launch token and an account that lists its pad.
fn rs_account() -> (TradingAccount, String) {
    let c = route_account(vec![Dex { id: a(RS), kind: DexKind::TokenCurve(venues::TokenPad::RevShare) }]);
    (c, format!("l0.{RS}"))
}

/// B4: a RevShare sell of `t` as a route leg (its pad pays wNEAR by `ft_transfer`).
fn rs_leg(t: &str) -> ChainLeg {
    ChainLeg::CurveSell(CurveTrade { gas: U64(95 * TGAS), ..curve(t, None, None) })
}

/// B4: `t` -> wNEAR in one layer, `first` (500 in, at least 5) beside a DCL leg (500 in, at least 5).
fn rs_sell(t: &str, first: ChainLeg) -> RouteOp {
    let pool = format!("{t}|wrap.near|100");
    route(
        t,
        1000,
        WRAP,
        10,
        vec![layer(vec![exact(first, 0, 500, 5), exact(dcl(&[&pool]), 0, 500, 5)], vec![])],
    )
}

/// The holder of the measure lock (C70-35's `K_MEASURE`), if held.
fn measuring() -> Option<String> {
    crate::chain::lock_of(crate::unwrap::K_MEASURE).map(|x| x.0)
}

fn borsh_cb<T: near_sdk::borsh::BorshDeserialize>(name: &str) -> (T, u64) {
    let rs = get_created_receipts();
    let r = rs
        .iter()
        .rev()
        .find(|r| {
            r.receiver_id == me()
                && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == name.as_bytes())
        })
        .unwrap_or_else(|| panic!("no {name} in {rs:?}"));
    match &r.actions[0] {
        MockAction::FunctionCallWeight { args, prepaid_gas, .. } => {
            (near_sdk::borsh::from_slice(args).unwrap(), prepaid_gas.as_gas())
        }
        _ => unreachable!(),
    }
}

/// The scheduled `on_wnear_credited`, run on the after view's `result`.
fn wnear_credited(c: &mut TradingAccount, result: PromiseResult) {
    let ((s, used, charged, bc, before), _) =
        borsh_cb::<(crate::SettleArgs, U128, U128, U128, U128)>("on_wnear_credited");
    route_cb_env(vec![result], 10);
    c.on_wnear_credited(s, used, charged, bc, before);
}

/// A callback receipt of this account at block `height`, with its promise results.
fn route_cb_env(results: Vec<PromiseResult>, height: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 10)
            .block_height(height)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results
    );
}

/// CTO ruling 4 (B2), B4 (plan §2.4, C70-35's rule): a one-layer route with a leg paying token_out in wNEAR its venue
/// forces (a RevShare curve sell) runs. Its execute takes the measure lock (`K_MEASURE`, as a lone RevShare sell does),
/// reads wNEAR beside layer 1 (the callback's last result), carries `unwrap_out` 0 and the route marker in its settle,
/// and its settle callback carries the unwrap and the measure's tail (the after view and `on_wnear_credited`). The same
/// route with a classic leg in its place takes none of it. Red before B4: E_ROUTE_NOT_BUILT.
#[test]
fn route_revshare_last_layer_runs() {
    use crate::unwrap::{MEASURE_CB_TGAS, SELL_UNWRAP_TGAS};
    let (mut c, t) = rs_account();
    device_at(T0 + 1);
    exec_raw(&mut c, vec![Op::Route(Box::new(rs_sell(&t, rs_leg(&t))))], "v1", NEAR);
    let (st, gas) = route_st();
    assert_eq!(
        (st["settle"]["unwrap_out"].as_str(), st["settle"]["route"].as_bool()),
        (Some("0"), Some(true))
    );
    assert_eq!(measuring().as_deref(), Some("v1"), "the measure lock, taken at the execute");
    assert_eq!(
        calls().iter().filter(|(r, m, ..)| r == &a(WRAP) && m == "ft_balance_of").count(),
        1,
        "wNEAR read beside layer 1"
    );
    assert_eq!(gas, gas_route_settled_cb(2) + (SELL_UNWRAP_TGAS + MEASURE_CB_TGAS) * TGAS);
    let (mut c, _) = rs_account();
    device_at(T0 + 2);
    exec_raw(&mut c, vec![Op::Route(Box::new(rs_sell(&t, classic(1, WRAP))))], "v2", NEAR);
    let (st, gas) = route_st();
    assert!(st["settle"].get("unwrap_out").is_none() && measuring().is_none(), "{st}");
    assert_eq!(gas, gas_route_settled_cb(2));
    assert!(!calls().iter().any(|(r, m, ..)| r == &a(WRAP) && m == "ft_balance_of"));
}

/// B4 (C70-35's rule at the route's settle): the settle reads wNEAR once more and settles with the difference
/// (`on_wnear_credited`, the lone sell's own step): the credit is unwrapped, wNEAR held before (1,000) never moves,
/// the lock freed. An unreadable before or a route that used nothing: nothing measured, the lock freed at once.
#[test]
fn route_revshare_settle_measures() {
    use crate::unwrap::SELL_UNWRAP_TGAS;
    let (mut c, t) = rs_account();
    let run = |c: &mut TradingAccount, id: &str| {
        device_at(T0 + 1);
        exec_raw(c, vec![Op::Route(Box::new(rs_sell(&t, rs_leg(&t))))], id, NEAR);
        route_st().0
    };
    let st = run(&mut c, "m1");
    route_settle(
        &mut c,
        st,
        vec![PromiseResult::Successful(b"true".to_vec()), ok_u(500), ok_u(1_000)],
        10 * NEAR,
    );
    let ((_, _, _, _, before), g) =
        borsh_cb::<(crate::SettleArgs, U128, U128, U128, U128)>("on_wnear_credited");
    assert_eq!((before, g), (U128(1000), (GAS_CALLBACK + SELL_UNWRAP_TGAS) * TGAS));
    assert!(calls().iter().any(|(r, m, ..)| r == &a(WRAP) && m == "ft_balance_of"), "the after view");
    assert!(events_of("settled").is_empty(), "nothing settles before the second read");
    wnear_credited(&mut c, ok_u(1_000 + 7));
    assert_eq!(settled().0, 1000);
    assert_eq!(unwrapped(), 7, "the credit only, never the 1,000 held");
    assert_eq!(measuring(), None, "the lock freed");
    // an unreadable before: no measure, the settle runs at once, the lock freed
    let st = run(&mut c, "m2");
    route_settle(
        &mut c,
        st,
        vec![PromiseResult::Successful(b"true".to_vec()), ok_u(500), PromiseResult::Failed],
        10 * NEAR,
    );
    assert!(!scheduled("on_wnear_credited"));
    assert_eq!((settled().0, unwrapped(), measuring()), (1000, 0, None));
    // nothing used (both legs failed): a failed swap, no measure, the lock freed
    let st = run(&mut c, "m3");
    route_settle(&mut c, st, vec![PromiseResult::Failed, PromiseResult::Failed, ok_u(1_000)], 10 * NEAR);
    assert!(!scheduled("on_wnear_credited"));
    assert_eq!((settled().0, unwrapped(), measuring()), (0, 0, None));
}

/// B4, U-S10's class (by design): while a measured route's window is open, another measured route (or a lone
/// RevShare sell) is refused E_Q_BUSY at its execute, nothing moved; a route that measures nothing is not.
#[test]
fn route_two_measured_e_q_busy_unit() {
    let (mut c, t) = rs_account();
    device_at(T0 + 1);
    exec_raw(&mut c, vec![Op::Route(Box::new(rs_sell(&t, rs_leg(&t))))], "q1", NEAR);
    assert_eq!(measuring().as_deref(), Some("q1"));
    // another RevShare token (l0's input lock is the first route's own, so this is the measure lock alone)
    let t2 = format!("l1.{RS}");
    device_at(T0 + 2);
    let second = || exec_raw(&mut c, vec![Op::Route(Box::new(rs_sell(&t2, rs_leg(&t2))))], "q2", NEAR);
    assert_eq!(panics(std::panic::AssertUnwindSafe(second)), crate::chain::E_Q_BUSY);
    assert!(get_created_receipts().is_empty());
    assert!(get_logs().iter().any(|l| l.contains(r##""q":"#wnear_out""##)), "{:?}", get_logs());
    device_at(T0 + 3);
    exec_raw(&mut c, vec![Op::Route(Box::new(rs_sell(&t2, classic(1, WRAP))))], "q3", NEAR);
    route_st();
}

/// U1 inline for a route (spec §4.2 rows 2 and 4: "U1 unwraps it"; found by the sandbox rows `row2_every_leg_fails` and
/// `row4_one_leg_fails_buy_and_sell`, where on_route_settled's own budget left the refund `refund_unwrap_pending`): a
/// wNEAR-spending route buy whose execute has room carries U1_GAS on on_route_settled, as a one-swap buy carries it on
/// its settle, so the refunded wNEAR is unwrapped in the settle.
#[test]
fn route_u1_inline_with_room() {
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    exec_raw(&mut c, buy_ops(buy_split(), 1000), "u1", NEAR);
    let (st, gas) = route_st();
    assert_eq!(st["settle"]["wrapped"], json!("1000"), "{st}");
    assert_eq!(gas, gas_route_settled_cb(2) + crate::unwrap::U1_GAS, "U1's gas on the route's settle");
}

// ======================= part 6 (slice B, B3): routes with middles (spec §2.2, §2.3, §4.2) =======================

/// The st of the last `name` callback scheduled, and its gas.
fn cb_st(name: &str) -> (Value, u64) {
    let rs = get_created_receipts();
    let r = rs
        .iter()
        .rev()
        .find(|r| {
            r.receiver_id == me()
                && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == name.as_bytes())
        })
        .unwrap_or_else(|| panic!("no {name} in {rs:?}"));
    match &r.actions[0] {
        MockAction::FunctionCallWeight { args, prepaid_gas, .. } => {
            let st: crate::chain::exec::RouteSt = near_sdk::borsh::from_slice(args).unwrap();
            (serde_json::to_value(st).unwrap(), prepaid_gas.as_gas())
        }
        _ => unreachable!(),
    }
}

/// Whether a `name` callback was scheduled.
fn scheduled(name: &str) -> bool {
    get_created_receipts().iter().any(|r| {
        r.receiver_id == me()
            && matches!(&r.actions[0], MockAction::FunctionCallWeight { method_name, .. } if method_name == name.as_bytes())
    })
}

/// The storage a route callback's context starts at. The mocked VM counts storage from this number, not from what the
/// execute stored, so it must cover every record a callback removes (B5: the route's stake, up to ~1 kB at 3 middles,
/// goes at the settle beside the locks).
const CB_STORAGE: u64 = 100_000;

/// A route callback `name(st)` with its promise results, at block `height`.
fn route_cb(c: &mut TradingAccount, name: &str, st: Value, results: Vec<PromiseResult>, height: u64) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 10)
            .block_height(height)
            .storage_usage(CB_STORAGE)
            .prepaid_gas(Gas::from_tgas(MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        results
    );
    let st = serde_json::from_value(st).unwrap();
    match name {
        "on_route_layer" => c.on_route_layer(st),
        "on_route_settled" => c.on_route_settled(st),
        _ => unreachable!(),
    }
}

/// The `ft_transfer_call`s of `token` scheduled: (receiver, amount).
fn sends(token: &str) -> Vec<(String, u128)> {
    calls()
        .iter()
        .filter(|(r, m, ..)| r == &a(token) && m == "ft_transfer_call")
        .map(|(_, _, j, ..)| {
            (j["receiver_id"].as_str().unwrap().to_string(), j["amount"].as_str().unwrap().parse().unwrap())
        })
        .collect()
}

/// NEAR -> USDC (classic, middle 1: min 60, max 200) -> meme over two DCL pools (60% / 40%, 2 meme per USDC).
fn m1() -> RouteOp {
    route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(vec![exact(classic(1, USDC), 1, 1000, 60)], vec![mid(USDC, 60, 200)]),
            layer(
                vec![
                    share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 6_000, 2, 1),
                    share(dcl(&["usdc.near|meme.near|2000"]), 1, 0, 4_000, 2, 1),
                ],
                vec![],
            ),
        ],
    )
}

/// A buy's ops: the wrap, every middle's and token_out's storage (C70-85), the route.
fn mids_ops(r: RouteOp) -> Vec<Op> {
    let mut ops = vec![Op::NearDeposit { amount: r.amount }];
    for t in r.layers.iter().flat_map(|l| &l.mids).map(|m| m.token.clone()).chain([r.token_out.clone()]) {
        ops.push(Op::StorageDeposit { token: t, amount: U128(0) });
    }
    ops.push(Op::Route(Box::new(r)));
    ops
}

/// A device executes `r`; the st of the `on_route_layer` it scheduled.
fn mids_exec(c: &mut TradingAccount, id: &str, r: RouteOp) -> Value {
    device_at(T0 + 1);
    exec_raw(c, mids_ops(r), id, NEAR);
    cb_st("on_route_layer").0
}

/// Layer 1 of `m1`: USDC's before, the leg's used, USDC's after.
fn l1(before: u128, used: u128, after: u128) -> Vec<PromiseResult> {
    vec![ok_u(before), ok_u(used), ok_u(after)]
}

fn held(id: &str, q: &str, amount: u128, reason: &str) -> Value {
    json!({"id": id, "q": q, "amount": amount.to_string(), "reason": reason})
}

/// Plan §2.3 (B3): `renew` renews only a lock its holder still holds, to LOCK_TTL_BLOCKS from now; a lost lock
/// (another holder's, past its TTL, released by the owner, or none) is never taken again. Red with the stub.
#[test]
fn renew_needs_holds() {
    let _c = route_account(vec![]);
    let at = |h: u64| testing_env!(VMContextBuilder::new().current_account_id(me()).block_height(h).build());
    at(1_000);
    crate::chain::lock("q.near", "r1");
    assert!(!crate::chain::renew("q.near", "r2"), "another holder's lock");
    assert_eq!(crate::chain::lock_of("q.near"), Some(("r1".to_string(), 1_300)));
    at(1_200);
    assert!(crate::chain::renew("q.near", "r1"), "its holder renews it");
    assert_eq!(crate::chain::lock_of("q.near"), Some(("r1".to_string(), 1_500)), "LOCK_TTL_BLOCKS from now");
    at(1_500);
    assert!(!crate::chain::renew("q.near", "r1"), "past its TTL: lost");
    assert_eq!(crate::chain::lock_of("q.near"), None, "never taken again");
    at(2_000);
    crate::chain::lock("z.near", "r1");
    at(2_100);
    crate::chain::release_lock("z.near");
    assert!(!crate::chain::renew("z.near", "r1"), "released by the owner: lost");
    assert_eq!(crate::chain::lock_of("z.near"), None);
    assert!(!crate::chain::renew("free.near", "r1"));
    assert_eq!(crate::chain::lock_of("free.near"), None);
}

/// Spec §2.3 step 2, §4.2 rows 11 and 13 (plan §2.2): two layer 2 legs of one middle each leave part of their input:
/// both parts are added to ONE Held record `<rid>:1` (as `chain_excess` accumulates), one `route_held{leg_failed}`
/// each; what they delivered settles as `route_done`.
#[test]
fn hold_accumulates_two_legs() {
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, "h1", m1());
    route_cb(&mut c, "on_route_layer", st, l1(5, 1000, 105), 1);
    assert_eq!(sends(USDC), vec![(DCL.to_string(), 60), (DCL.to_string(), 40)], "100 split 60 / 40");
    let (st, _) = cb_st("on_route_settled");
    route_cb(&mut c, "on_route_settled", st, vec![ok_u(50), ok_u(10)], 2);
    assert_eq!(
        events_of("route_held"),
        vec![held("h1:1", USDC, 10, "leg_failed"), held("h1:1", USDC, 30, "leg_failed")]
    );
    let r = crate::chain::load_route("h1:1").expect("the Held record");
    assert_eq!(
        (r.state, r.credited, r.q),
        (crate::chain::RouteState::Held, U128(40), a(USDC)),
        "one record: 10 + 30"
    );
    // out: ⌈120 × 50 / 60⌉ + ⌈80 × 10 / 40⌉
    assert_eq!(events_of("route_done"), vec![json!({"id": "h1", "out": "120"})]);
    assert_eq!(settled().0, 1000);
    assert_eq!(crate::chain::lock_of(USDC), None, "USDC free again");
}

/// Spec §2.2: the execute locks every middle, reads one before per middle, sends layer 1 after the befores and one
/// after per middle layer 1 produces, then `on_route_layer` with the downstream budget (§5.1). C70-85: a middle not
/// registered in the same execute is refused E_OUTPUT_STORAGE before anything moves.
#[test]
fn route_mids_dispatch() {
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    let mut bare = mids_ops(m1());
    bare.remove(1);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, bare, "d0", NEAR))),
        crate::fires::E_OUTPUT_STORAGE
    );
    assert!(get_created_receipts().is_empty());
    let st = mids_exec(&mut c, "d1", m1());
    assert_eq!(crate::chain::lock_of(USDC).map(|l| l.0), Some("d1".to_string()), "the middle locked");
    let views = calls().into_iter().filter(|(r, m, ..)| r == &a(USDC) && m == "ft_balance_of").count();
    assert_eq!(views, 2, "USDC's before and after");
    assert_eq!(sends(WRAP), vec![(CL.to_string(), 1000)]);
    assert_eq!(st["k"], json!(0));
    assert_eq!(st["sent"], json!(["1000", "0", "0"]));
    let (_, gas) = cb_st("on_route_layer");
    let lg: Vec<u64> = check(&m1()).unwrap().legs.iter().map(|l| l.gas).collect();
    // U1 (the execute had room): every route callback carries its unwrap gas to whichever one settles
    assert_eq!(st["u1"], json!(crate::unwrap::U1_GAS));
    assert_eq!(
        gas,
        gas_after(&m1(), &lg, 0).unwrap() + crate::unwrap::U1_GAS,
        "layer 2's legs, the settle, U1"
    );
}

/// Spec §4.2 row 2 with middles: layer 1's only leg fails: a failed swap (the spend back, no fee), nothing measured,
/// no hold, the middle free again.
#[test]
fn route_mids_every_layer1_leg_fails() {
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, "f2", m1());
    route_cb(&mut c, "on_route_layer", st, vec![ok_u(5), PromiseResult::Failed, ok_u(5)], 1);
    assert!(events_of("route_held").is_empty() && events_of("route_done").is_empty(), "{:?}", get_logs());
    assert!(sends(USDC).is_empty());
    assert_eq!(settled().0, 0);
    assert_eq!(crate::chain::lock_of(USDC), None);
}

/// Spec §4.2 rows 5, 6 and 14: the middle unreadable (`not_delivered`, held at 0: no record), below its bound
/// (`below_mid`), or its lock lost (past LOCK_TTL_BLOCKS: `lock_lost`, held at credited): nothing more is sent, the
/// fee on layer 1's NEAR is earned, no route_done.
/// All three are reachable on a device and run on the sandbox too: rows 5 and 6 in
/// `rs11_rs12_one_middle_short_or_not_delivered`, row 14 in `rs34_delayed_layers_and_the_owners_release` (a layer
/// delayed past LOCK_TTL_BLOCKS, and the owner's release of a lock past its renewal).
#[test]
fn route_mids_held_before_layer2() {
    for (n, (after, height, amount, reason)) in [
        (PromiseResult::Failed, 1, 0u128, "not_delivered"),
        (ok_u(55), 1, 50, "below_mid"),
        (ok_u(105), 300, 100, "lock_lost"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut c = route_account(vec![]);
        let id = format!("h{n}");
        let st = mids_exec(&mut c, &id, m1());
        route_cb(&mut c, "on_route_layer", st, vec![ok_u(5), ok_u(1000), after], height);
        assert_eq!(events_of("route_held"), vec![held(&format!("{id}:1"), USDC, amount, reason)], "{reason}");
        let rec = crate::chain::load_route(&format!("{id}:1")).map(|r| r.credited);
        assert_eq!(rec, (amount > 0).then_some(U128(amount)), "{reason}");
        assert!(sends(USDC).is_empty() && !scheduled("on_route_settled"), "{reason}: nothing sent");
        assert!(events_of("route_done").is_empty());
        let (u, fee, _) = settled();
        assert_eq!((u, fee), (1000, 10), "{reason}: the fee earned on the NEAR used");
        assert_eq!(crate::chain::lock_of(USDC), None);
    }
}

/// One §4.2 row: its reason and the st edit that reaches it.
type StEdit = (&'static str, fn(&mut Value));

/// Spec §4.2 rows 7, 8, 9 and 10 at layer 2's send, with st edited (plan finding F3, CTO ruling 27 Nov: unit only):
/// the pre-check (`below_final`), a share of 0 (`dust`), the venue switched off (`send_refused` + `venue_off`), a body
/// that re-parses to another output (`leg_invalid`). Each holds the source middle whole at credited and sends nothing.
/// Why a device's own signed numbers never reach them:
/// - row 7: check_route rule 14 has every destination's planned minimums meet its bound at their floor
///   (`route_row14_bounds_at_their_floor`), and §2.4's φ never scales a source below its pro rata
///   (`phi_never_below_pro_rata`), so the legs sent into a destination always carry its scaled bound;
/// - row 8 at φ = 1: a middle credited below min_mid is killed `below_mid` first (`route_mids_held_before_layer2`),
///   and rule 14b refuses a share leg whose min⁰ = min_for(floor(min_mid × bps / 10,000)) is 0
///   (`route_min0_zero_refused`), so floor(credited × bps / 10,000) >= 1 for every consumer; only φ < 1 reaches it;
/// - row 9 is reachable (the operator switches the venue off mid-route): sandbox `row9_venue_off_mid_route`;
/// - row 10: rules 8-9 re-parse every leg's signed body at the execute (`leg_of`; `route_legs_reparse_to_their_plan`,
///   `rhea_and_dcl_bodies_reparse`), and the re-parse at the send reads the same body with the same tokens.
#[test]
fn route_mids_held_at_send() {
    let edits: [StEdit; 4] = [
        ("below_final", |st| {
            for l in [0, 1] {
                st["route"]["layers"][1]["legs"][l]["input"]["Share"]["rate"] =
                    json!({"out": "1", "per": "2"});
            }
        }),
        ("dust", |st| {
            st["route"]["layers"][1]["legs"][0]["input"]["Share"]["bps"] = json!(9_999);
            st["route"]["layers"][1]["legs"][1]["input"]["Share"]["bps"] = json!(1);
        }),
        ("venue_off", |_| super::v170_frozen::restrict(1, crate::platform::records::VF_ENABLED)),
        ("leg_invalid", |st| {
            st["route"]["layers"][1]["legs"][0]["leg"]["DclSwap"]["pool_ids"] =
                json!(["usdc.near|zec.omft.near|100"]);
        }),
    ];
    for (n, (reason, edit)) in edits.into_iter().enumerate() {
        let mut c = route_account(vec![]);
        let id = format!("s{n}");
        let mut st = mids_exec(&mut c, &id, m1());
        edit(&mut st);
        route_cb(&mut c, "on_route_layer", st, l1(5, 1000, 105), 1);
        assert_eq!(events_of("route_held"), vec![held(&format!("{id}:1"), USDC, 100, reason)], "{reason}");
        assert_eq!(events_of("send_refused").len(), usize::from(reason == "venue_off"), "{reason}");
        assert!(sends(USDC).is_empty() && !scheduled("on_route_settled"), "{reason}: nothing sent");
        assert_eq!(settled().0, 1000);
        assert_eq!(crate::chain::lock_of(USDC), None);
    }
}

/// Spec §4.2 row 17 (a device): a middle's delta above its `max_mid` trades `max_mid`; the excess stays plain balance
/// (no Held record, no event).
#[test]
fn route_mids_excess_stays_plain() {
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, "x1", m1());
    route_cb(&mut c, "on_route_layer", st, l1(5, 1000, 305), 1);
    assert_eq!(sends(USDC), vec![(DCL.to_string(), 120), (DCL.to_string(), 80)], "max_mid 200 traded");
    assert!(events_of("route_held").is_empty());
    assert!(crate::chain::load_route("x1:x1").is_none());
}

/// Spec §4.2 row 12: every consumer of a middle fails: the whole middle Held `leg_failed` (one record), no route_done;
/// the buy's fee earned.
#[test]
fn route_mids_every_consumer_fails() {
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, "c1", m1());
    route_cb(&mut c, "on_route_layer", st, l1(5, 1000, 105), 1);
    let (st, _) = cb_st("on_route_settled");
    route_cb(&mut c, "on_route_settled", st, vec![PromiseResult::Failed, PromiseResult::Failed], 2);
    assert_eq!(
        events_of("route_held"),
        vec![held("c1:1", USDC, 60, "leg_failed"), held("c1:1", USDC, 40, "leg_failed")]
    );
    assert_eq!(crate::chain::load_route("c1:1").unwrap().credited, U128(100));
    assert!(events_of("route_done").is_empty());
    let (u, fee, _) = settled();
    assert_eq!((u, fee), (1000, 10));
}

/// Spec §4.2 rows 3, 5 and 6c (GF-R9's shape): of two middles in one layer, the one whose producer failed is not
/// delivered; the other goes on alone, `min_final` scaled to its weight (§2.4: 80 / 200 of 200, so 80 <= its 90);
/// `route_layer` lists the failed leg; the buy's fee on the NEAR used.
#[test]
fn route_mids_one_of_two_fails() {
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, "t1", two_mids());
    let res = vec![ok_u(0), ok_u(0), PromiseResult::Failed, ok_u(400), ok_u(0), ok_u(45)];
    route_cb(&mut c, "on_route_layer", st, res, 1);
    assert_eq!(events_of("route_held"), vec![held("t1:1", USDC, 0, "not_delivered")]);
    assert_eq!(
        events_of("route_layer"),
        vec![json!({"id": "t1", "layer": 1, "mids": [{"m": 1, "credited": "0", "live": false},
            {"m": 2, "credited": "45", "live": true}], "used": ["0", "400"], "failed": [0], "next": ["0", "45"]})]
    );
    assert_eq!(sends(USDT), vec![(CL.to_string(), 45)]);
    assert!(sends(USDC).is_empty());
    let (st, _) = cb_st("on_route_settled");
    route_cb(&mut c, "on_route_settled", st, vec![ok_u(45)], 2);
    assert_eq!(events_of("route_done"), vec![json!({"id": "t1", "out": "90"})]);
    let (u, fee, back) = settled();
    assert_eq!((u, fee, back), (400, 4, 600 + 6));
}

/// Spec §4.2 row 13b (GF-R10's shape): a direct layer 1 leg to meme fills beside a branch whose middle is short: the
/// middle Held `below_mid`, the route settles at once (nothing left to send) with `route_done` from the direct leg.
#[test]
fn route_mids_direct_beside_held_branch() {
    let r = route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(
                vec![
                    exact(dcl(&["wrap.near|meme.near|100"]), 0, 500, 50),
                    exact(classic(1, USDC), 1, 500, 50),
                ],
                vec![mid(USDC, 50, 100)],
            ),
            layer(vec![share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 1, 1)], vec![]),
        ],
    );
    assert_eq!(code(&r), "accepted");
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, "b1", r);
    route_cb(&mut c, "on_route_layer", st, vec![ok_u(0), ok_u(500), ok_u(500), ok_u(40)], 1);
    assert_eq!(events_of("route_held"), vec![held("b1:1", USDC, 40, "below_mid")]);
    assert_eq!(events_of("route_done"), vec![json!({"id": "b1", "out": "50"})]);
    assert!(!scheduled("on_route_settled"));
    assert_eq!(settled().0, 1000);
}

/// Spec §4.3, plan §2.3 (GF-R11's skip-layer shape): every layer callback renews the locks the route still needs, so
/// USDC (measured at layer 1, consumed at layer 3) is held through layer 2's callback 450 blocks after the execute,
/// past the TTL it was taken with; ZEC is released once layer 2 consumed it.
#[test]
fn route_mids_skip_layer_renewed() {
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, "k1", skip());
    let res = vec![ok_u(5), ok_u(5), ok_u(5), ok_u(500), ok_u(500), ok_u(60), ok_u(60)];
    route_cb(&mut c, "on_route_layer", st, res, 200);
    assert_eq!(crate::chain::lock_of(USDC), Some(("k1".to_string(), 500)), "renewed at layer 1's callback");
    assert_eq!(sends(ZEC), vec![(CL.to_string(), 55)]);
    let (st, _) = cb_st("on_route_layer");
    route_cb(&mut c, "on_route_layer", st, vec![ok_u(55), ok_u(60)], 450);
    assert_eq!(crate::chain::lock_of(ZEC), None, "consumed by layer 2");
    assert_eq!(crate::chain::lock_of(USDC), Some(("k1".to_string(), 750)));
    assert_eq!(sends(USDT), vec![(DCL.to_string(), 55)]);
    assert_eq!(sends(USDC), vec![(DCL.to_string(), 55)]);
    assert!(events_of("route_held").is_empty(), "{:?}", get_logs());
    let (st, _) = cb_st("on_route_settled");
    route_cb(&mut c, "on_route_settled", st, vec![ok_u(55), ok_u(55)], 451);
    assert_eq!(events_of("route_done"), vec![json!({"id": "k1", "out": "110"})]);
    for t in [USDC, USDT] {
        assert_eq!(crate::chain::lock_of(t), None, "{t} free at the end");
    }
}

/// B4: USDC -> l0 (classic, middle 1) -> wNEAR by the RevShare sell, the last layer.
fn rs_mids(t: &str) -> RouteOp {
    route(
        USDC,
        1000,
        WRAP,
        10,
        vec![
            layer(vec![exact(classic(1, t), 1, 1000, 100)], vec![mid(t, 100, 200)]),
            layer(vec![share(rs_leg(t), 1, 0, 10_000, 1, 1)], vec![]),
        ],
    )
}

/// B4 on a route with middles (plan §2.4, spec §2.3 step 7): a last layer's RevShare leg runs. The measure lock joins
/// the route's lock set: layer 1's callback renews it with the middles it still needs, then sends the sell. Lost (its
/// TTL passed, or another holder), the route stops as for any lost lock: the measured middle held `lock_lost`, the
/// sell never sent, nothing measured. Red before B4: E_ROUTE_NOT_BUILT at the execute.
#[test]
fn route_revshare_last_layer_runs_mids() {
    let (mut c, t) = rs_account();
    let ops = |r: RouteOp| vec![Op::StorageDeposit { token: a(&t), amount: U128(0) }, Op::Route(Box::new(r))];
    device_at(T0 + 1);
    exec_raw(&mut c, ops(rs_mids(&t)), "w1", NEAR);
    let (st, _) = cb_st("on_route_layer");
    assert_eq!(measuring().as_deref(), Some("w1"));
    let taken = crate::chain::lock_of(crate::unwrap::K_MEASURE).unwrap().1;
    // layer 1's results: l0 before, the leg's used, l0 after, wNEAR before
    let l1 = || vec![ok_u(0), ok_u(1000), ok_u(150), ok_u(1_000)];
    route_cb(&mut c, "on_route_layer", st.clone(), l1(), 100);
    assert_eq!(
        crate::chain::lock_of(crate::unwrap::K_MEASURE),
        Some(("w1".to_string(), 100 + crate::chain::LOCK_TTL_BLOCKS)),
        "renewed with the middle (taken at {taken})"
    );
    assert!(calls().iter().any(|(r, m, ..)| r == &a(&t) && m == "sell"), "the RevShare sell sent");
    let (st2, _) = cb_st("on_route_settled");
    assert_eq!(st2["wbefore"], json!("1000"), "the before rides to the settle");
    // the measure lock lost before layer 1's callback (another holder now): lock_lost, nothing sent, no measure
    let (mut c, _) = rs_account();
    device_at(T0 + 1);
    exec_raw(&mut c, ops(rs_mids(&t)), "w2", NEAR);
    let (st, _) = cb_st("on_route_layer");
    crate::chain::unlock(crate::unwrap::K_MEASURE, "w2");
    crate::chain::lock(crate::unwrap::K_MEASURE, "other");
    route_cb(&mut c, "on_route_layer", st, l1(), 100);
    assert_eq!(
        events_of("route_held"),
        vec![json!({"id": "w2:1", "q": t, "amount": "150", "reason": "lock_lost"})]
    );
    assert!(!calls().iter().any(|(r, m, ..)| r == &a(&t) && m == "sell"), "the sell never sent");
    assert!(!scheduled("on_wnear_credited"));
    assert_eq!(measuring().as_deref(), Some("other"), "another holder's lock is never freed");
    assert_eq!(settled().0, 1000);
}

/// B4 (plan §2.4): a wNEAR-forced leg outside the last layer stays refused E_ROUTE_NOT_BUILT before anything moves
/// (its credit would land before a later lock could be lost). A pin: refused at the base too.
#[test]
fn route_revshare_outside_last_layer_not_built() {
    let (mut c, t) = rs_account();
    let r = route(
        &t,
        1000,
        WRAP,
        10,
        vec![
            layer(
                vec![exact(rs_leg(&t), 0, 500, 5), exact(classic(1, USDC), 1, 500, 50)],
                vec![mid(USDC, 50, 100)],
            ),
            layer(vec![share(dcl(&["usdc.near|wrap.near|100"]), 1, 0, 10_000, 1, 10)], vec![]),
        ],
    );
    device_at(T0 + 1);
    let ops = vec![Op::StorageDeposit { token: a(USDC), amount: U128(0) }, Op::Route(Box::new(r))];
    assert_eq!(panics(std::panic::AssertUnwindSafe(|| exec_raw(&mut c, ops, "v1", NEAR))), E_ROUTE_NOT_BUILT);
    assert!(get_created_receipts().is_empty());
}

/// Plan finding F1 (B3): 15 middles need 16 legs in one line (each middle has one producer and one consumer, so 16
/// layers), and at MIN_SWAP_GAS a leg that line's G_route passes 940: refused E_GAS. The longest line that fits at
/// MIN_SWAP_GAS (B3's measured layer budgets) is pinned below.
#[test]
fn route_line_of_mids_at_min_swap_gas() {
    let line = |n: usize| {
        let tok = |i: usize| match i {
            0 => WRAP.to_string(),
            i if i == n => X.to_string(),
            i => format!("m{i}.near"),
        };
        let g = U64(crate::MIN_SWAP_GAS * TGAS);
        let layers = (0..n)
            .map(|i| {
                let (tin, tout) = (tok(i), tok(i + 1));
                let body = if i % 2 == 0 {
                    ChainLeg::RheaSwap {
                        dex: a(CL),
                        hops: vec![RheaPathHop { pool_id: i as u64, token_out: a(&tout) }],
                        gas: g,
                    }
                } else {
                    ChainLeg::DclSwap { dex: a(DCL), pool_ids: vec![format!("{tin}|{tout}|100")], gas: g }
                };
                let to = if i + 1 == n { 0 } else { (i + 1) as u8 };
                let leg =
                    if i == 0 { exact(body, to, 100, 100) } else { share(body, i as u8, to, 10_000, 1, 1) };
                let mids = if i + 1 == n { vec![] } else { vec![mid(&tout, 100, 200)] };
                layer(vec![leg], mids)
            })
            .collect();
        route(WRAP, 100, X, 100, layers)
    };
    assert_eq!(code(&line(16)), "E_GAS", "15 middles");
    // B3's `route_gas` (the execute's sends + `gas_after(0)`) is B2's sum, term by term, but for each layer
    // callback's own budget, keyed on what it reads (layer k - 1) plus the most any later layer sends
    for r in [m1(), two_mids(), skip(), line(8)] {
        let lg: Vec<u64> = check(&r).unwrap().legs.iter().map(|l| l.gas).collect();
        let a = crate::chain::GAS_ACTION * TGAS;
        let m = r.layers.iter().map(|l| l.mids.len() as u64).sum::<u64>();
        let mut b2 = lg.iter().map(|g| g + a).sum::<u64>()
            + m * 2 * (crate::chain::GAS_CHAIN_VIEW + crate::chain::GAS_ACTION) * TGAS;
        let n = r.layers.len();
        for k in 1..n {
            let max =
                |f: fn(&crate::chain::route::RouteLayer) -> usize| r.layers[k..].iter().map(f).max().unwrap();
            let legs = r.layers[k - 1].legs.len() + max(|l| l.legs.len());
            let mids = r.layers[k - 1].mids.len() + max(|l| l.mids.len());
            b2 += crate::chain::route::gas_route_layer_cb(legs as u64, mids as u64) + a;
        }
        b2 += crate::chain::route::gas_route_settled_cb(r.layers.last().unwrap().legs.len() as u64)
            + a
            + crate::chain::route::gas_route_exec(lg.len() as u64, m);
        assert_eq!(check(&r).unwrap().gas, b2);
    }
    let fit = (3..=16).rev().find(|n| code(&line(*n)) == "accepted").expect("a line fits");
    let p = check(&line(fit)).unwrap();
    println!("{} middles at MIN_SWAP_GAS: G_route {} TGas", fit - 1, p.gas / TGAS);
    assert_eq!(fit - 1, 11, "the longest line at MIN_SWAP_GAS: 11 middles");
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

/// B5 (CTO ruling 2, 27 Nov; Ruling 4, the storage stake): two routes, or a route and a 24/7 fire, can be in flight
/// on one account at once (a device route locks only its middles and a non-wNEAR token_in; `upgrade::mark_in_flight`
/// counts fires, never refuses), and any tx of the account's keys takes its prepay from liquid NEAR (external-facts
/// A5d). So the execute stakes, before its door, the storage of every Held record the route can write: one per middle
/// (`<rid>:<m>`: 40 + its key + its value, 162 + q + origin; its id in `ri` and in `rh`), plus `ri` and `rh`
/// themselves, as the value bytes of one `sk` + rid record (40 + its key + them); the door then reads liquid NEAR with
/// that stake already out of it. A 3-middle line (the mocked VM's gas count stops a 9-middle one's execute; the
/// sandbox rows run 9): the stake is there after the execute, sized so; the storage the execute holds at the door is
/// read from a try refused there (the mocked VM keeps its writes) and holds the stake; at RESERVE + it - 1 yocto free
/// the execute is refused E_RESERVE with nothing sent, at RESERVE + it it is sent. Red before the stake: no `sk`
/// record (the door added the Held bytes to RESERVE as a count, which a prepay could take).
#[test]
fn route_door_stakes_its_held_storage() {
    let n = 4;
    let tok = |i: usize| match i {
        0 => WRAP.to_string(),
        i if i == n => X.to_string(),
        i => format!("m{i}.near"),
    };
    let g = U64(crate::MIN_SWAP_GAS * TGAS);
    let layers = (0..n)
        .map(|i| {
            let (tin, tout) = (tok(i), tok(i + 1));
            let body = if i % 2 == 0 {
                ChainLeg::RheaSwap {
                    dex: a(CL),
                    hops: vec![RheaPathHop { pool_id: i as u64, token_out: a(&tout) }],
                    gas: g,
                }
            } else {
                ChainLeg::DclSwap { dex: a(DCL), pool_ids: vec![format!("{tin}|{tout}|100")], gas: g }
            };
            let to = if i + 1 == n { 0 } else { (i + 1) as u8 };
            let leg = if i == 0 { exact(body, to, 100, 100) } else { share(body, i as u8, to, 10_000, 1, 1) };
            let mids = if i + 1 == n { vec![] } else { vec![mid(&tout, 100, 200)] };
            layer(vec![leg], mids)
        })
        .collect();
    let r = route(WRAP, 100, X, 100, layers);
    let ops = || {
        let mut o = vec![Op::NearDeposit { amount: U128(100) }];
        o.extend((1..=n).map(|i| Op::StorageDeposit { token: a(&tok(i)), amount: U128(0) }));
        o.push(Op::Route(Box::new(r.clone())));
        o
    };
    let rid = "rv-a";
    let held: u128 = (1..n)
        .map(|m| {
            let id = format!("{rid}:{m}").len();
            (40 + 2 + id + 162 + tok(m).len() + WRAP.len() + 2 * (4 + id)) as u128
        })
        .sum::<u128>()
        + 2 * (40 + 2 + 4);
    let byte = env::storage_byte_cost().as_yoctonear();
    let at = |balance: u128| {
        let mut c = route_account(vec![]);
        ctx_gas(me().as_str(), 0, balance, T0 + 1, MOCK_PREPAID_TGAS);
        let got = outcome(|| exec_raw(&mut c, ops(), rid, NEAR));
        (got, env::storage_usage(), get_created_receipts())
    };
    let stake = || env::storage_read(&[b"sk".as_slice(), rid.as_bytes()].concat());
    // the door's outflow: the wrap and each leg's yocto, as the execute sends them
    let (got, _, sent) = at(10 * NEAR);
    assert_eq!(got, "ok");
    assert_eq!(stake().map(|v| v.len() as u128), Some(held), "the stake: one `sk` record of the Held bytes");
    let out: u128 = sent
        .iter()
        .flat_map(|r| &r.actions)
        .map(|x| match x {
            MockAction::FunctionCallWeight { attached_deposit, .. } => attached_deposit.as_yoctonear(),
            MockAction::Transfer { deposit, .. } => deposit.as_yoctonear(),
            _ => 0,
        })
        .sum();
    // the least balance the execute admits (each try on a fresh account), then one yocto under it: refused at the
    // last door, which is the reserve check (the storage it holds there kept by the mocked VM)
    let (mut lo, mut hi) = (RESERVE, 10 * NEAR);
    while lo < hi {
        let m = lo + (hi - lo) / 2;
        if at(m).0 == "ok" {
            hi = m;
        } else {
            lo = m + 1;
        }
    }
    let (got, door, sent) = at(lo - 1);
    assert_eq!((got.as_str(), sent.len()), ("E_RESERVE", 0), "one yocto under the least admitted balance");
    assert!(stake().is_some(), "the stake is written before the door reads liquid NEAR");
    // the buy's fee (1% of the 100 wrapped) is kept liquid at the door too (lib.rs `native_out`)
    let fee = 100 * 100 / 10_000;
    let want = u128::from(door) * byte + out + fee + RESERVE;
    let staked = 40 + 2 + rid.len() as u128 + held;
    println!(
        "B5 door: {held} B of Held records for {} middles, staked as {staked} B; admitted from {lo} yocto (want \
         {want}: {door} B held at the door with the stake, {out} out, {fee} fee)",
        n - 1
    );
    assert_eq!(lo, want, "the door admits at RESERVE + the stake, not below");
    assert_eq!(at(lo).0, "ok");
}

/// B5 (Ruling 4): a route's stake shrinks by what each layer callback writes and is gone after the settle. `two_mids`
/// with layer 1 delivering USDC below its min (Held `below_mid`, a record written in `on_route_layer`) while USDT
/// goes on: the layer callback's net storage change is 0 (its Held record paid from the stake), the stake smaller by
/// that; the settle ends the route and removes it. A one-layer route (no middle, nothing it can hold) stakes nothing.
/// Red before the stake: no `sk` record.
#[test]
fn route_stake_shrinks_per_layer_and_goes_at_the_settle() {
    let id = "sk1";
    let stake = || env::storage_read(&[b"sk".as_slice(), id.as_bytes()].concat()).map(|v| v.len() as u64);
    let mut c = route_account(vec![]);
    let st = mids_exec(&mut c, id, two_mids());
    let want = crate::chain::held_bytes(&format!("{id}:1"), &a(USDC), &a(WRAP))
        + crate::chain::held_bytes(&format!("{id}:2"), &a(USDT), &a(WRAP))
        + crate::chain::HELD_INDEX_BYTES;
    assert_eq!(stake(), Some(want), "staked at the execute");
    // befores, the two legs' used, USDC's after (30: below its 60) and USDT's (45)
    let res = vec![ok_u(0), ok_u(0), ok_u(600), ok_u(400), ok_u(30), ok_u(45)];
    route_cb(&mut c, "on_route_layer", st, res, 1);
    assert_eq!(events_of("route_held"), vec![held(&format!("{id}:1"), USDC, 30, "below_mid")]);
    assert!(crate::chain::load_route(&format!("{id}:1")).is_some(), "the Held record");
    let grown = env::storage_usage() as i64 - CB_STORAGE as i64;
    let left = stake().expect("the stake stays while the route works");
    println!("B5 stake: {want} B staked, {left} B after layer 1 (its callback's net change {grown} B)");
    assert!(grown <= 0, "layer 1's Held record paid from the stake: net {grown} B");
    assert!(left < want, "the stake shrank by what layer 1 wrote");
    let (st, _) = cb_st("on_route_settled");
    route_cb(&mut c, "on_route_settled", st, vec![ok_u(45)], 2);
    assert_eq!(events_of("route_done").len(), 1);
    assert_eq!(stake(), None, "gone after the settle");
    // a one-layer route stakes nothing
    let mut c = route_account(vec![]);
    device_at(T0 + 1);
    exec_raw(&mut c, mids_ops(buy_split()), "sk2", NEAR);
    assert_eq!(env::storage_read(b"sksk2"), None, "no middle, no stake");
}

// ======================= part 7 (slices C & D): route orders, rebase, tax gate, AdapterSwap, CoSigRouteMsg =======================

fn route_ctx_input(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64, height: u64, input: Vec<u8>) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(30 * NEAR))
        .block_timestamp(now)
        .block_height(height)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(MOCK_PREPAID_TGAS));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    let mut vc = b.build();
    vc.input = input.into();
    testing_env!(vc);
}

fn route_order_account(extra: Vec<Dex>) -> TradingAccount {
    let mut c = route_account(extra);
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
    crate::tests::v170_config::allocated();
    c
}

fn ro_raw_key(id: u64) -> Vec<u8> {
    [b"ro".as_slice(), &id.to_le_bytes()].concat()
}

#[allow(clippy::too_many_arguments)]
fn place_route_json(
    c: &mut TradingAccount,
    tin: &str,
    tout: &str,
    amount: u128,
    min_out: u128,
    dexes: &[&str],
    route: Value,
    extra: Option<(&str, Value)>,
    now: u64,
) -> u64 {
    let mut body = json!({
        "token_in": tin,
        "token_out": tout,
        "amount_in": amount.to_string(),
        "min_out": min_out.to_string(),
        "trigger_meta": r#"{"kind":"limit"}"#,
        "expires_at_ns": (T0 + 3_600 * NS_PER_SEC).to_string(),
        "dexes": dexes,
        "route": route,
    });
    if let Some((k, v)) = extra {
        body[k] = v;
    }
    route_ctx_input(me().as_str(), None, 0, now, 100, body.to_string().into_bytes());
    c.place_order(
        a(tin),
        a(tout),
        U128(amount),
        U128(min_out),
        r#"{"kind":"limit"}"#.into(),
        U64(T0 + 3_600 * NS_PER_SEC),
        dexes.iter().map(|s| a(s)).collect(),
    )
    .0
}

fn fire_route_order(c: &mut TradingAccount, id: u64, ops: Vec<Op>, cosig: Option<crate::fires::CoSig>, now: u64, height: u64) {
    route_ctx_input(me().as_str(), Some(auto_pk()), 0, now, height, vec![]);
    c.execute_order(U64(id), ops, cosig, crate::tests::rev(U64(id)));
}

#[test]
fn cd_route_order_place_check_view_cancel() {
    let mut c = route_order_account(vec![]);
    let route_json = json!({
        "mids": [[{"token": USDC, "min_mid": "60", "max_mid": "200"}], []],
        "edges": [
            {"layer": 0, "from": 0, "to": 1, "venues": [CL], "rate": {"out": "60", "per": "1000"}},
            {"layer": 1, "from": 1, "to": 0, "venues": [DCL], "rate": {"out": "2", "per": "1"}}
        ]
    });
    // via + route mutual exclusion
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            place_route_json(
                &mut c,
                WRAP,
                X,
                1000,
                100,
                &[CL, DCL],
                route_json.clone(),
                Some(("via", json!({"q": USDC, "leg1_dex": CL, "leg2_dex": DCL, "min_mid": "60", "max_mid": "200"}))),
                T0 + 2,
            );
        })),
        "E_BAD_ORDER",
        "via and route must be mutually exclusive"
    );
    let id = place_route_json(&mut c, WRAP, X, 1000, 100, &[CL, DCL], route_json.clone(), None, T0 + 2);
    assert!(env::storage_read(&ro_raw_key(id)).is_some(), "ro record stored under ro + order_id");
    assert!(c.get_order_route(U64(id)).is_some(), "get_order_route returns Some for route order");
    assert!(c.get_order_route(U64(999)).is_none(), "get_order_route returns None for missing order");
    let ov: Value = serde_json::to_value(c.get_order(U64(id)).unwrap()).unwrap();
    assert!(ov.get("route").is_some_and(|r| !r.is_null()), "OrderView carries route: {ov}");
    assert!(ov.get("via").is_none());
    let list: Vec<Value> = serde_json::to_value(c.get_orders()).unwrap().as_array().unwrap().clone();
    let sid = id.to_string();
    assert!(list.iter().any(|x| x["id"].as_str() == Some(sid.as_str()) && x.get("route").is_some()));
    // F_ROUTE_ORDERS off refuses both placement and fire (E_FEATURE_OFF:ROUTE_ORDERS)
    crate::tests::v170_config::sync_ctx(T0 + 2);
    crate::tests::v170_config::with_records(|r| {
        r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).features_off |=
            1 << crate::platform::model::F_ROUTE_ORDERS;
    });
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            place_route_json(&mut c, WRAP, X, 1000, 100, &[CL, DCL], route_json.clone(), None, T0 + 2);
        })),
        "E_FEATURE_OFF:ROUTE_ORDERS"
    );
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            let r = route(
                WRAP,
                1000,
                X,
                100,
                vec![
                    layer(vec![exact(classic(1, USDC), 1, 1000, 60)], vec![mid(USDC, 60, 200)]),
                    layer(vec![share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 2, 1)], vec![]),
                ],
            );
            fire_route_order(&mut c, id, vec![Op::Route(Box::new(r))], None, T0 + 2, 100);
        })),
        "E_FEATURE_OFF:ROUTE_ORDERS"
    );
    // restore feature on and cancel cleans up ro
    crate::tests::v170_config::sync_ctx(T0 + 2);
    crate::tests::v170_config::with_records(|r| {
        r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).features_off &=
            !(1 << crate::platform::model::F_ROUTE_ORDERS);
    });
    device_at(T0 + 3);
    c.cancel_order(U64(id));
    assert!(env::storage_read(&ro_raw_key(id)).is_none(), "cancel_order must remove ro");
    assert!(c.get_order_route(U64(id)).is_none(), "cancel_order clears get_order_route");
}

#[test]
fn cd_update_order_route_mids_and_edges() {
    let mut c = route_order_account(vec![]);
    let id = place_route_json(
        &mut c,
        WRAP,
        X,
        1000,
        100,
        &[CL, DCL],
        json!({
            "mids": [[{"token": USDC, "min_mid": "60", "max_mid": "200"}], []],
            "edges": [
                {"layer": 0, "from": 0, "to": 1, "venues": [CL], "rate": {"out": "60", "per": "1000"}},
                {"layer": 1, "from": 1, "to": 0, "venues": [DCL], "rate": {"out": "2", "per": "1"}}
            ]
        }),
        None,
        T0 + 2,
    );
    let upd: Op = serde_json::from_value(json!({
        "UpdateOrder": {
            "order_id": id.to_string(),
            "amount_in": "1000",
            "route_mids": [[{"min_mid": "70", "max_mid": "250"}], []],
            "route_edges": [
                {"layer": 0, "from": 0, "to": 1, "venues": ["*"], "rate": {"out": "70", "per": "1000"}},
                {"layer": 1, "from": 1, "to": 0, "venues": [DCL], "rate": {"out": "3", "per": "1"}}
            ]
        }
    }))
    .expect("OrderUpdate accepts route_mids and route_edges");
    device_at(T0 + 3);
    c.execute(vec![upd], "upd-ro-1".into(), U64(T0 + 60 * NS_PER_SEC), U128(0));
    let o = c.get_order(U64(id)).unwrap();
    assert_eq!(o.revision, U64(1));
    assert!(o.order.dexes.contains(&a(DCL)) && o.order.dexes.contains(&a(CL)));
    let ov = serde_json::to_value(&o).unwrap();
    assert_eq!(ov["route"]["mids"][0][0]["min_mid"], "70");
    assert_eq!(ov["route"]["edges"][1]["rate"]["out"], "3");
    // plain dexes edit on a route order refused E_BAD_ORDER
    let bad_dexes: Op = serde_json::from_value(json!({
        "UpdateOrder": {"order_id": id.to_string(), "amount_in": "1000", "dexes": [CL]}
    }))
    .unwrap();
    device_at(T0 + 4);
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            c.execute(vec![bad_dexes], "upd-ro-2".into(), U64(T0 + 60 * NS_PER_SEC), U128(0))
        })),
        "E_BAD_ORDER"
    );
}

#[test]
fn cd_execute_route_order_checks_and_t2t() {
    let mut c = route_order_account(vec![]);
    let id = place_route_json(
        &mut c,
        USDT,
        X,
        1000,
        100,
        &[CL, DCL],
        json!({
            "mids": [[{"token": USDC, "min_mid": "60", "max_mid": "200"}], []],
            "edges": [
                {"layer": 0, "from": 0, "to": 1, "venues": [CL], "rate": {"out": "60", "per": "1000"}},
                {"layer": 1, "from": 1, "to": 0, "venues": [DCL], "rate": {"out": "2", "per": "1"}}
            ]
        }),
        None,
        T0 + 2,
    );
    let r = route(
        USDT,
        1000,
        X,
        100,
        vec![
            layer(vec![exact(classic(1, USDC), 1, 1000, 60)], vec![mid(USDC, 60, 200)]),
            layer(vec![share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 2, 1)], vec![]),
        ],
    );
    let ops = vec![
        Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(X), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::Route(Box::new(r.clone())),
    ];
    // below stored rate floor => E_ORDER_MID (snapshot & restore storage on panic as NEAR tx rollback)
    let mut bad_rate = r.clone();
    bad_rate.layers[1].legs[0].input = LegIn::Share { bps: 10_000, rate: ChainRate { out: U128(19), per: U128(10) } };
    let snap = near_sdk::mock::with_mocked_blockchain(|b| b.take_storage());
    env::set_blockchain_interface(near_sdk::MockedBlockchain::new(
        VMContextBuilder::new().build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        vec![],
        snap.clone(),
        Default::default(),
        None,
    ));
    assert_eq!(
        panics(std::panic::AssertUnwindSafe(|| {
            fire_route_order(
                &mut c,
                id,
                vec![
                    Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) },
                    Op::StorageDeposit { token: a(X), amount: U128(MAX_STORAGE_DEPOSIT) },
                    Op::Route(Box::new(bad_rate)),
                ],
                None,
                T0 + 3,
                101,
            )
        })),
        crate::chain::E_ORDER_MID
    );
    env::set_blockchain_interface(near_sdk::MockedBlockchain::new(
        VMContextBuilder::new().build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        vec![],
        snap,
        Default::default(),
        None,
    ));
    // valid token->token route order fire succeeds
    fire_route_order(&mut c, id, ops, None, T0 + 4, 102);
    let (st, _) = cb_st("on_route_layer");
    assert_eq!(st["settle"]["order_id"], id.to_string());
}

#[test]
fn cd_route_order_excess_mid_and_reduce() {
    let mut c = route_order_account(vec![]);
    let a_in = NEAR;
    let l1_a = 6 * NEAR / 10;
    let l1_b = 4 * NEAR / 10;
    let m_min_s = 5 * NEAR / 100;
    let m_min_f = 6 * NEAR / 100;
    let m_max = NEAR / 10;
    let delta = 15 * NEAR / 100;
    let excess = delta - m_max;
    let m_out = NEAR / 10;
    let id = place_route_json(
        &mut c,
        WRAP,
        X,
        a_in,
        m_out,
        &[CL, DCL],
        json!({
            "mids": [[{"token": USDC, "min_mid": m_min_s.to_string(), "max_mid": m_max.to_string()}], []],
            "edges": [
                {"layer": 0, "from": 0, "to": 1, "venues": [CL], "rate": {"out": "1", "per": "10"}},
                {"layer": 0, "from": 0, "to": 0, "venues": [DCL], "rate": {"out": "1", "per": "10"}},
                {"layer": 1, "from": 1, "to": 0, "venues": [DCL], "rate": {"out": "1", "per": "1"}}
            ]
        }),
        None,
        T0 + 2,
    );
    let r = route(
        WRAP,
        a_in,
        X,
        m_out,
        vec![
            layer(
                vec![
                    exact(classic(1, USDC), 1, l1_a, m_min_f),
                    exact(dcl(&["wrap.near|meme.near|100"]), 0, l1_b, 4 * NEAR / 100),
                ],
                vec![mid(USDC, m_min_f, m_max)],
            ),
            layer(vec![share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 1, 1)], vec![]),
        ],
    );
    let ops = vec![
        Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(X), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::NearDeposit { amount: U128(a_in) },
        Op::Route(Box::new(r)),
    ];
    fire_route_order(&mut c, id, ops, None, T0 + 3, 101);
    let (st, _) = cb_st("on_route_layer");
    // layer 1: leg 0 fills 0.6 NEAR, leg 1 fails (0 used => partial 0.6/1.0), USDC delta = 0.15 > max_mid 0.10
    route_cb(&mut c, "on_route_layer", st, vec![ok_u(0), ok_u(l1_a), PromiseResult::Failed, ok_u(delta)], 102);
    assert!(
        events_of("route_held").iter().any(|e| e["reason"] == "excess_mid" && e["amount"] == excess.to_string()),
        "excess_mid {excess} held: {:?}",
        events_of("route_held")
    );
    let (st, _) = cb_st("on_route_settled");
    route_cb(&mut c, "on_route_settled", st, vec![ok_u(m_max)], 103);
    assert_eq!(events_of("order_reduced").len(), 1);
    let o = c.get_order(U64(id)).unwrap();
    assert_eq!(o.order.amount_in.0, l1_b);
    let ov = serde_json::to_value(&o).unwrap();
    assert_eq!(ov["route"]["mids"][0][0]["min_mid"], (2 * NEAR / 100).to_string());
    assert_eq!(ov["route"]["mids"][0][0]["max_mid"], (4 * NEAR / 100).to_string());
}

#[test]
fn cd_route_order_rebase_plain_and_route_tails_and_builder() {
    let mut c = route_order_account(vec![]);
    ctx("owner.near", 1, 10 * NEAR, T0 + 2);
    c.owner_approve_builder("bld.near".parse().unwrap(), 500);
    // 1) two-middle route where m1 -> MEME (plain tail, fails -> in-place rebase) and m2 -> ZEC -> MEME (route tail, fails -> new id rebase)
    let id = place_route_json(
        &mut c,
        WRAP,
        X,
        1000,
        200,
        &[CL, DCL],
        json!({
            "mids": [
                [
                    {"token": USDC, "min_mid": "50", "max_mid": "200"},
                    {"token": USDT, "min_mid": "50", "max_mid": "200"}
                ],
                [{"token": ZEC, "min_mid": "50", "max_mid": "200"}],
                []
            ],
            "edges": [
                {"layer": 0, "from": 0, "to": 1, "venues": [CL], "rate": {"out": "1", "per": "5"}},
                {"layer": 0, "from": 0, "to": 2, "venues": [DCL], "rate": {"out": "1", "per": "5"}},
                {"layer": 1, "from": 1, "to": 0, "venues": [DCL], "rate": {"out": "3", "per": "1"}},
                {"layer": 1, "from": 2, "to": 3, "venues": [CL], "rate": {"out": "1", "per": "1"}},
                {"layer": 2, "from": 3, "to": 0, "venues": [DCL], "rate": {"out": "2", "per": "1"}}
            ]
        }),
        Some(("builder", json!({"b": "bld.near", "f": 500}))),
        T0 + 3,
    );
    let r = route(
        WRAP,
        1000,
        X,
        200,
        vec![
            layer(
                vec![exact(classic(1, USDC), 1, 500, 100), exact(dcl(&["wrap.near|usdt.near|100"]), 2, 500, 100)],
                vec![mid(USDC, 50, 200), mid(USDT, 50, 200)],
            ),
            layer(
                vec![
                    share(dcl(&["usdc.near|meme.near|100"]), 1, 0, 10_000, 3, 1),
                    share(classic(2, ZEC), 2, 3, 10_000, 1, 1),
                ],
                vec![mid(ZEC, 50, 200)],
            ),
            layer(vec![share(dcl(&["zec.omft.near|meme.near|100"]), 3, 0, 10_000, 2, 1)], vec![]),
        ],
    );
    let ops = vec![
        Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(USDT), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(ZEC), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(X), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::NearDeposit { amount: U128(1000) },
        Op::Route(Box::new(r)),
    ];
    fire_route_order(&mut c, id, ops, None, T0 + 4, 101);
    let (st, _) = cb_st("on_route_layer");
    // layer 1: both legs fill whole; m1 delivers 60, m2 delivers 40 (below 50 -> USDT killed below_mid immediately!)
    route_cb(&mut c, "on_route_layer", st, vec![ok_u(0), ok_u(0), ok_u(0), ok_u(500), ok_u(500), ok_u(60), ok_u(40)], 102);
    // layer 2: m1->MEME fails (0 used -> USDC held leg_failed; m2->ZEC was skipped and layer 3 has nothing -> route_end)
    let (st, _) = cb_st("on_route_layer");
    route_cb(&mut c, "on_route_layer", st, vec![PromiseResult::Failed], 103);
    let rebs = events_of("order_rebased");
    assert_eq!(rebs.len(), 2, "{rebs:?}");
    assert!(rebs.iter().any(|e| e["mid"] == 2 && e["tail"] == "route"));
    assert!(rebs.iter().any(|e| e["mid"] == 1 && e["tail"] == "plain"));
    // in-place plain rebase preserves builder and enforces rate floor (3 * 60 = 180)
    let o_in = c.get_order(U64(id)).unwrap();
    assert_eq!((o_in.order.token_in.as_str(), o_in.order.amount_in.0, o_in.order.min_out.0), (USDC, 60, 180));
    assert_eq!(o_in.builder.as_ref().map(|b| b.f), Some(500));
    assert!(env::storage_read(&ro_raw_key(id)).is_none(), "in-place plain rebase removes old ro");
    // new order has route tail USDT -> ZEC -> MEME with builder carried over
    let nid: u64 = rebs.iter().find(|e| e["tail"] == "route").unwrap()["order_id"].as_str().unwrap().parse().unwrap();
    let o_new = c.get_order(U64(nid)).unwrap();
    assert_eq!((o_new.order.token_in.as_str(), o_new.order.amount_in.0), (USDT, 40));
    assert_eq!(o_new.builder.as_ref().map(|b| b.f), Some(500));
    assert!(env::storage_read(&ro_raw_key(nid)).is_some(), "route-tail rebase stores ro on new order");
}

#[test]
fn cd_route_order_tax_gate() {
    let mut c = route_order_account(vec![]);
    let tax_tok = "tok.nearlytrade.near";
    let id = place_route_json(
        &mut c,
        WRAP,
        tax_tok,
        1000,
        100,
        &[CL, DCL],
        json!({
            "mids": [[{"token": USDC, "min_mid": "50", "max_mid": "200"}], []],
            "edges": [
                {"layer": 0, "from": 0, "to": 1, "venues": [CL], "rate": {"out": "1", "per": "10"}},
                {"layer": 1, "from": 1, "to": 0, "venues": [DCL], "rate": {"out": "2", "per": "1"}}
            ]
        }),
        None,
        T0 + 2,
    );
    let r = route(
        WRAP,
        1000,
        tax_tok,
        100,
        vec![
            layer(vec![exact(classic(1, USDC), 1, 1000, 100)], vec![mid(USDC, 50, 200)]),
            layer(vec![share(dcl(&["usdc.near|tok.nearlytrade.near|100"]), 1, 0, 10_000, 2, 1)], vec![]),
        ],
    );
    let ops = vec![
        Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(tax_tok), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::NearDeposit { amount: U128(1000) },
        Op::Route(Box::new(r)),
    ];
    fire_route_order(&mut c, id, ops, None, T0 + 3, 101);
    assert!(
        get_created_receipts().iter().any(|rc| rc.receiver_id.as_str() == tax_tok),
        "tax view must be scheduled before dispatch_route"
    );
    assert!(scheduled("on_tax_gate_route"), "on_tax_gate_route must be scheduled");
}

#[test]
fn cd_route_order_adapter_swap_end_to_end() {
    let mut c = route_order_account(vec![Dex { id: a("adapter.near"), kind: DexKind::Adapter }]);
    let id = place_route_json(
        &mut c,
        WRAP,
        X,
        1000,
        100,
        &[CL, "adapter.near"],
        json!({
            "mids": [[{"token": USDC, "min_mid": "50", "max_mid": "200"}], []],
            "edges": [
                {"layer": 0, "from": 0, "to": 1, "venues": [CL], "rate": {"out": "1", "per": "10"}},
                {"layer": 1, "from": 1, "to": 0, "venues": ["adapter.near"], "rate": {"out": "2", "per": "1"}}
            ]
        }),
        None,
        T0 + 2,
    );
    let adp = ChainLeg::AdapterSwap { dex: a("adapter.near"), route: "adp-r1".into(), gas: U64(150 * TGAS) };
    let r = route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(vec![exact(classic(1, USDC), 1, 1000, 100)], vec![mid(USDC, 50, 200)]),
            layer(vec![share(adp, 1, 0, 10_000, 2, 1)], vec![]),
        ],
    );
    let ops = vec![
        Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(X), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::NearDeposit { amount: U128(1000) },
        Op::Route(Box::new(r)),
    ];
    fire_route_order(&mut c, id, ops, None, T0 + 3, 101);
    let (st, _) = cb_st("on_route_layer");
    route_cb(&mut c, "on_route_layer", st, vec![ok_u(0), ok_u(1000), ok_u(80)], 102);
    assert_eq!(sends(USDC), vec![("adapter.near".to_string(), 80)]);
}

#[test]
fn cd_cosig_route_msg_and_binding() {
    use crate::fires::{bind, bound_of_ops, cosig_msg, CoSig, CoSigFields, COSIG_ROUTE_TAG, E_COSIG_MISMATCH};
    let parsed: Result<CoSig, _> = serde_json::from_value(json!({
        "h": 7,
        "fields": {
            "nonce": 0,
            "min_out_final": "100",
            "path": [],
            "route": {
                "layers": [[
                    {"from": 0, "to": 1, "input": "600", "out": "60", "per": "0", "hops": [{"venue": CL, "pool": "1"}]},
                    {"from": 0, "to": 2, "input": "400", "out": "40", "per": "0", "hops": [{"venue": DCL, "pool": "wrap.near|usdt.near|100"}]}
                ], [
                    {"from": 1, "to": 0, "input": "10000", "out": "2", "per": "1", "hops": [{"venue": DCL, "pool": "usdc.near|meme.near|100"}]},
                    {"from": 2, "to": 0, "input": "10000", "out": "2", "per": "1", "hops": [{"venue": CL, "pool": "2"}]}
                ]],
                "mids": [[{"min_mid": "60", "max_mid": "70"}, {"min_mid": "40", "max_mid": "50"}], []]
            }
        },
        "sigs": []
    }));
    let cosig = parsed.expect("CoSigFields must accept route binding");
    // 1) Derive binding from Op::Route with two middles + StorageDeposit ops (UNR-D-18e binds all StorageDeposit ops in canonical `path`).
    let (m, w, mut al, f) = (me(), a(WRAP), allow(), a("fees.near"));
    al.push(Dex { id: a("adapter.near"), kind: DexKind::Adapter });
    let e = Env { me: &m, wrap: &w, allow: &al, referrer: &f, fee_bps: 100, now_ns: T0 };
    let r = two_mids();
    let ops = vec![
        Op::StorageDeposit { token: a(USDC), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(USDT), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::StorageDeposit { token: a(X), amount: U128(MAX_STORAGE_DEPOSIT) },
        Op::Route(Box::new(r.clone())),
    ];
    let b = bound_of_ops(&e, &ops).expect("bound_of_ops on two_mids");
    assert_eq!(b.path.len(), 3, "UNR-D-18e: route fire binds all StorageDeposit ops");
    assert!(b.chain_mid.is_none());
    let mut fields = CoSigFields {
        nonce: 0,
        min_out_final: U128(200),
        path: b.path.clone(),
        chain_mid: None,
        step: None,
        width_bps: None,
        route: b.route.clone(),
    };
    assert_eq!(bind(&fields, &b, None), Ok(()));
    // UNR-D-18e: altering or dropping a StorageDeposit fails bind and changes cosig_msg bytes.
    let b_no_reg = bound_of_ops(&e, &[Op::Route(Box::new(r.clone()))]).unwrap();
    assert!(b_no_reg.path.is_empty());
    assert_eq!(bind(&fields, &b_no_reg, None), Err(E_COSIG_MISMATCH));
    let mut fields_no_reg = fields.clone();
    fields_no_reg.path.clear();
    assert_ne!(cosig_msg(m.as_str(), 42, 3, 99, &fields), cosig_msg(m.as_str(), 42, 3, 99, &fields_no_reg));
    // Golden borsh check for CoSigRouteMsg: matches explicit nttrade-fireterms-route-v1 borsh encoding byte for byte.
    let bytes = cosig_msg(m.as_str(), 42, 3, 99, &fields);
    assert!(bytes.windows(COSIG_ROUTE_TAG.len()).any(|w| w == COSIG_ROUTE_TAG.as_bytes()));
    let expected_path: Vec<(u128, Vec<crate::fires::Hop>)> = b
        .path
        .iter()
        .map(|s| (s.amount_in.0, s.hops.clone()))
        .collect();
    let mut expected: Vec<u8> = vec![];
    near_sdk::borsh::BorshSerialize::serialize(
        &(
            COSIG_ROUTE_TAG,
            m.as_str(),
            crate::platform::model::ROLE_RELAYER,
            42u64,
            3u64,
            99u64,
            0u64,
            200u128,
            &expected_path,
            &vec![
                vec![
                    (0u8, 1u8, 600u128, 60u128, 0u128, vec![crate::fires::Hop { venue: CL.into(), pool: "1".into() }]),
                    (0u8, 2u8, 400u128, 40u128, 0u128, vec![crate::fires::Hop { venue: DCL.into(), pool: "wrap.near|usdt.near|100".into() }]),
                ],
                vec![
                    (1u8, 0u8, 10_000u128, 2u128, 1u128, vec![crate::fires::Hop { venue: DCL.into(), pool: "usdc.near|meme.near|100".into() }]),
                    (2u8, 0u8, 10_000u128, 2u128, 1u128, vec![crate::fires::Hop { venue: CL.into(), pool: "2".into() }]),
                ],
            ],
            &vec![vec![(60u128, 70u128), (40u128, 50u128)], vec![]],
            Option::<u8>::None,
            Option::<u32>::None,
        ),
        &mut expected,
    )
    .unwrap();
    assert_eq!(bytes, expected, "CoSigRouteMsg borsh must match §6.4 + UNR-D-18e specification");
    // Every field mismatch refused E_COSIG_MISMATCH: from, to, input, out, per, hops, mids, min_out, path, chain_mid
    let mut bad = fields.clone();
    bad.route.as_mut().unwrap().layers[0][0].from = 1;
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.route.as_mut().unwrap().layers[0][0].to = 2;
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.route.as_mut().unwrap().layers[0][0].input = U128(601);
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.route.as_mut().unwrap().layers[0][0].out = U128(61);
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.route.as_mut().unwrap().layers[1][0].per = U128(2);
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.route.as_mut().unwrap().layers[1][0].hops[0].pool = "wrong".into();
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.route.as_mut().unwrap().mids[0][0].min_mid = U128(59);
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.min_out_final = U128(201);
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    let mut bad = fields.clone();
    bad.path = cosig.fields.path.clone();
    bad.path.push(crate::fires::Strand { amount_in: U128(1), hops: vec![] });
    assert_eq!(bind(&bad, &b, None), Err(E_COSIG_MISMATCH));
    fields.route = None;
    assert_eq!(bind(&fields, &b, None), Err(E_COSIG_MISMATCH));
    // AdapterSwap leg in route binds with `{token_out}|{sha256(route)}`
    let adp_route = route(
        WRAP,
        1000,
        X,
        100,
        vec![
            layer(vec![exact(classic(1, USDC), 1, 1000, 100)], vec![mid(USDC, 50, 200)]),
            layer(
                vec![share(
                    ChainLeg::AdapterSwap { dex: a("adapter.near"), route: "adp-r1".into(), gas: U64(150 * TGAS) },
                    1,
                    0,
                    10_000,
                    2,
                    1,
                )],
                vec![],
            ),
        ],
    );
    let b_adp = bound_of_ops(&e, &[Op::Route(Box::new(adp_route))]).unwrap();
    let leg2 = &b_adp.route.as_ref().unwrap().layers[1][0];
    assert_eq!(leg2.hops[0].venue, "adapter.near");
    assert!(leg2.hops[0].pool.starts_with(&format!("{X}|")));
}

