//! Card queue-contract, the gas-fit pass (task 3, the 300 TGas edge). A client attaches at most 300 TGas to a
//! device execute (packages/trade fee-hop.ts `executeGas`: the budget + 25 margin, capped at MAX_GAS 300). Each row
//! is one op shape at its gas edge, run through the real `execute` (mocked VM): its need is the least prepaid gas
//! `run`'s checks accept (check_gas, the fee hop's), found by search, never a formula re-typed here: the numbers
//! the clients' per-version gas cap is set from.
use super::*;
use near_sdk::serde_json::json;

const B: &str = "partner.near";
const MEME: &str = "meme.near";
const RHEA: &str = "v2.ref-finance.near";
const DCL: &str = "dclv2.ref-labs.near";
const PLACH: &str = "dex.intear.near";
/// What a client attaches at most (packages/trade fee-hop.ts `executeGas`, @nt/facts MAX_GAS).
const CLIENT_MAX_TGAS: u64 = 300;
/// A sell's min_out whose 1% fee (0.95 N) the account's free NEAR can't pay (tests/v161.rs LOW): the fee hop.
const MIN95: u128 = 95 * NEAR;
const LOW: u128 = LOCKED + GD_LOCK + NEAR / 2;
const RICH: u128 = 50 * NEAR;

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

struct Shape {
    name: &'static str,
    shards: bool,
    balance: u128,
    builder: bool,
    ops: Vec<Op>,
}

/// A shape on an account that also lists Kelytra (`super::v170_frozen::account_with`): its name starts "Kelytra".
fn on_kelytra(s: &Shape) -> bool {
    s.name.starts_with("Kelytra")
}

/// W31: a shape on an account that also lists the Nira factory (`super::v170_frozen::NIRA`): its name starts "Nira".
fn on_nira(s: &Shape) -> bool {
    s.name.starts_with("Nira")
}

/// What the client attaches over the need, every shape: 10 (@nt/facts executeMargin 38 = GAS_OVERHEAD + 10). A Shards
/// sell too since queue-contract item 5: its budget counts the settle callback's GAS_PER_ACTION (lib.rs:1749) once per
/// execute (packages/trade/src/ops.ts mapRoute; tests/tests/shards.rs `w25_shards_sell_at_the_client_attach`).
const CLIENT_MARGIN: u64 = 10;
/// W39: the RevShare launchpad (a token `l0.` under it) on a shape whose name starts "RevShare".
const REVSHARE: &str = "revshare-launch.near";
/// The RevShare sell's op gas as the clients declare it (packages/trade venues/pads.ts revshare sell 95).
const REVSHARE_SELL_TGAS: u64 = 95;

/// `s` executed by the device at `tgas` prepaid on a fresh account: "ok" or the refusal.
fn run_at(s: &Shape, tgas: u64) -> String {
    let mut c = if s.shards {
        new_shards_account()
    } else if on_kelytra(s) {
        super::v170_frozen::account_with(&[(super::v170_frozen::KELYTRA, DexKind::Kelytra)])
    } else if s.name.starts_with("RevShare") {
        super::v170_frozen::account_with(&[(
            REVSHARE,
            DexKind::TokenCurve(crate::venues::TokenPad::RevShare),
        )])
    } else if s.name.starts_with("Nearrr") {
        super::v170_frozen::account_with(&[(
            super::v170_frozen::NEARRR,
            DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr),
        )])
    } else if on_nira(s) {
        super::v170_frozen::account_with(&[(
            super::v170_frozen::NIRA,
            DexKind::FactoryCurve(crate::venues::FactoryPad::Nira),
        )])
    } else {
        new_account()
    };
    if s.builder {
        ctx("owner.near", 1, 10 * NEAR, T0);
        c.owner_approve_builder(a(B), 1_000);
    }
    c.caps = caps(1_000 * NEAR, 1_000 * NEAR);
    let mut vc = VMContextBuilder::new()
        .current_account_id(me())
        .predecessor_account_id(me())
        .signer_account_id(me())
        .account_balance(NearToken::from_yoctonear(s.balance))
        .block_timestamp(T0 + 1)
        .storage_usage(STORAGE_BYTES)
        .prepaid_gas(Gas::from_tgas(tgas))
        .build();
    if s.builder {
        vc.input = json!({"builder": {"b": B, "f": 1_000}}).to_string().into_bytes().into();
    }
    testing_env!(vc);
    let ops = s.ops.clone();
    outcome(move || c.execute(ops, "edge".into(), U64(T0 + 60 * NS_PER_SEC), U128(100 * NEAR)))
}

/// The least whole TGas at which `s` runs, and that 1 TGas less is refused E_GAS (the edge is `run`'s gas check, not
/// the mocked VM running out).
fn need(s: &Shape) -> u64 {
    need_of(s.name, |tgas| run_at(s, tgas))
}

/// `need` for any run: `run(tgas)` is "ok" or the refusal.
fn need_of(name: &str, run: impl Fn(u64) -> String) -> u64 {
    let (mut lo, mut hi) = (1u64, crate::chain::MAX_TX_GAS_TGAS);
    assert_eq!(run(hi), "ok", "{name}: refused at {hi}");
    while lo < hi {
        let mid = (lo + hi) / 2;
        if run(mid) == "ok" {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    assert_eq!(run(lo - 1), "E_GAS", "{name}: below its need {lo} TGas");
    lo
}

/// W35: a tax-gated order fire (the gate is set for an order fire only, lib.rs:1247-1256): a buy order of `GATED`
/// through `dex`, its template added at `view_gas` (v170_dispatch.rs `add_taxed`), fired by the relayer (`relayer`:
/// with the output's StorageDeposit, C70-85, as the executor sends it) or the device (none required).
struct Gated {
    name: &'static str,
    dex: &'static str,
    view_gas: u8,
    relayer: bool,
    ops: Vec<Op>,
}

/// A Nearrr-template token (`tax_state`, venues/tax.rs `TaxKind::Nearrr`, the template the sandbox rows publish).
const GATED: &str = "x.newpad.near";

/// `g` fired at `tgas` prepaid on a fresh account: "ok" or the refusal, and the gate's view (method, TGas) it scheduled.
fn gated_at(g: &Gated, tgas: u64) -> (String, Option<(String, u64)>) {
    let mut c = new_account();
    ctx("owner.near", 1, 10 * NEAR, T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    super::v170_config::allocated();
    c.caps = caps(1_000 * NEAR, 1_000 * NEAR);
    ctx_pk(me().as_str(), None, 0, T0 + 1);
    let id = c
        .place_order(
            a("wrap.near"),
            a(GATED),
            U128(NEAR / 10),
            U128(100),
            "{}".into(),
            U64(T0 + 30 * 86_400 * NS_PER_SEC),
            vec![a(g.dex)],
        )
        .0;
    super::v170_config::with_records(|r| {
        r.px.get_or_insert_with(|| crate::platform::records::Px::empty(0)).add_taxed(
            "newpad.near",
            crate::platform::model::tax_kind_code(crate::venues::tax::TaxKind::Nearrr),
            g.view_gas,
        );
    });
    ctx_pk_gas(me().as_str(), g.relayer.then(auto_pk), 0, T0 + 2, tgas);
    let ops = crate::tests::out_regs(&c, Some(id), g.ops.clone());
    if g.relayer {
        assert!(matches!(&ops[0], Op::StorageDeposit { token, .. } if token.as_str() == GATED), "{}", g.name);
    }
    let r = outcome(|| c.execute_order(U64(id), ops, None, crate::tests::rev(U64(id))));
    let view = get_created_receipts().into_iter().filter(|x| x.receiver_id.as_str() == GATED).find_map(|x| {
        x.actions.iter().find_map(|y| match y {
            near_sdk::mock::MockAction::FunctionCallWeight { method_name, prepaid_gas, .. } => {
                let m = String::from_utf8(method_name.clone()).unwrap_or_default();
                (m == "tax_state").then(|| (m, prepaid_gas.as_gas() / TGAS))
            }
            _ => None,
        })
    });
    (r, view)
}

fn gated() -> Vec<(Gated, u64)> {
    let tenth = NEAR / 10;
    let ta = format!("nep141:{GATED}");
    let rhea = ftc("wrap.near", RHEA, tenth, rhea_msg("wrap.near", GATED, 200), MAX_SWAP_GAS_RHEA);
    let plach =
        ftc("wrap.near", PLACH, tenth, plach_msg("nep141:wrap.near", &ta, tenth, 200), MAX_SWAP_GAS_PLACH);
    let plach_dn = vec![
        Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["near".into(), ta.clone()] },
        Op::PlachDepositNear {
            dex: a(PLACH),
            amount: U128(tenth),
            msg: plach_msg("near", &ta, tenth, 200),
            gas: U64(MAX_SWAP_GAS_PLACH * TGAS),
        },
    ];
    let g = |name, dex, view_gas, relayer, ops: Vec<Op>| Gated { name, dex, view_gas, relayer, ops };
    // layout §11.1: run + GAS_OVERHEAD 26; the gate GATE_EXTRA_TGAS 34 at view gas 5, 49 at 20; the output's
    // StorageDeposit 15
    vec![
        (g("Gated Rhea 200 fire (device), view gas 5", RHEA, 5, false, vec![rhea.clone()]), 293),
        (g("Gated Rhea 200 fire (device), view gas 20", RHEA, 20, false, vec![rhea.clone()]), 308),
        (
            g(
                "Gated Rhea 200 fire + StorageDeposit (relayer), view gas 5",
                RHEA,
                5,
                true,
                vec![rhea.clone()],
            ),
            308,
        ),
        (g("Gated Rhea 200 fire + StorageDeposit (relayer), view gas 20", RHEA, 20, true, vec![rhea]), 323),
        (g("Gated Plach 265 fire (device), view gas 5", PLACH, 5, false, vec![plach.clone()]), 358),
        (g("Gated Plach 265 fire (device), view gas 20", PLACH, 20, false, vec![plach.clone()]), 373),
        (
            g(
                "Gated Plach 265 fire + StorageDeposit (relayer), view gas 5",
                PLACH,
                5,
                true,
                vec![plach.clone()],
            ),
            373,
        ),
        (
            g("Gated Plach 265 fire + StorageDeposit (relayer), view gas 20", PLACH, 20, true, vec![plach]),
            388,
        ),
        (
            g(
                "Gated Plach register_assets + deposit_near 265 + StorageDeposit (relayer), view gas 5",
                PLACH,
                5,
                true,
                plach_dn.clone(),
            ),
            383,
        ),
        (
            g(
                "Gated Plach register_assets + deposit_near 265 + StorageDeposit (relayer), view gas 20",
                PLACH,
                20,
                true,
                plach_dn,
            ),
            398,
        ),
    ]
}

/// W35 (W31's open, layout §11.1): the tax-gated order fires in the need search, each need asserted against its
/// sandbox row's (v170_output_storage.rs `w25_gated_*`, venues_tax.rs C2) and the gate's view run at its view gas.
#[test]
fn gas_fit_gated_fires() {
    // the executor sizes every gate at its max, view gas TAX_VIEW_GAS_MAX (49), and adds 10 (W27, CTO ruling B:
    // services/executor/src/tax.ts:36 `gateExtraTgas`, executor.ts:4639)
    let gate = |view: u64| view + crate::venues::tax::GAS_TAX_GATE_CB + 2 * GAS_PER_ACTION;
    let max = gate(u64::from(crate::platform::model::TAX_VIEW_GAS_MAX));
    for (g, want) in gated() {
        let n = need_of(g.name, |tgas| gated_at(&g, tgas).0);
        let attach = n - gate(u64::from(g.view_gas)) + max + 10;
        println!("EDGE {} | need {n} TGas | executor attach {attach}", g.name);
        assert_eq!(n, want, "{}: need", g.name);
        assert!(attach <= 500, "{}: attaches {attach} TGas, past 500 (external-facts A3)", g.name);
        let (r, view) = gated_at(&g, n);
        assert_eq!(r, "ok", "{}", g.name);
        assert_eq!(view, Some(("tax_state".into(), u64::from(g.view_gas))), "{}: the gate's view", g.name);
    }
}

fn ftc(token: &str, dex: &str, amount: u128, msg: String, tgas: u64) -> Op {
    Op::FtTransferCall {
        token: a(token),
        receiver_id: a(dex),
        amount: U128(amount),
        msg,
        gas: U64(tgas * TGAS),
    }
}

fn plach_msg(asset_in: &str, asset_out: &str, amount: u128, min: u128) -> String {
    json!({"operations": [
        {"SwapSimple": {"dex_id": "slimedragon.near/xyk", "message": "AAAAAQ==", "asset_in": asset_in,
            "asset_out": asset_out, "amount": {"Amount": {"ExactIn": amount.to_string()}}, "constraint": min.to_string()}},
        {"Withdraw": {"asset_id": asset_out, "amount": {"Full": {"at_least": min.to_string()}},
            "to": null, "rescue_address": null}}
    ], "referrer": "fees.near"})
    .to_string()
}

fn dcl_sell(min: u128) -> String {
    json!({"Swap": {"pool_ids": ["meme.near|wrap.near|2000"], "output_token": "wrap.near",
        "min_output_amount": min.to_string()}})
    .to_string()
}

fn sd(token: &str) -> Op {
    Op::StorageDeposit { token: a(token), amount: U128(1_250_000_000_000_000_000_000) }
}

fn shapes() -> Vec<Shape> {
    let tenth = NEAR / 10;
    let plain = |name, balance, ops| Shape { name, shards: false, balance, builder: false, ops };
    let with_b = |name, balance, ops| Shape { name, shards: false, balance, builder: true, ops };
    // min_out 1 N: a fee base the builder's fee is > 0 on (a 0 fee adds no GAS_BUILDER, lib.rs `bsettle`), paid
    // from RICH's NEAR (no hop)
    let plach_sell = ftc(
        MEME,
        PLACH,
        1_000,
        plach_msg("nep141:meme.near", "nep141:wrap.near", 1_000, NEAR),
        MAX_SWAP_GAS_PLACH,
    );
    let plach_buy = Op::PlachDepositNear {
        dex: a(PLACH),
        amount: U128(tenth),
        msg: plach_msg("near", "nep141:meme.near", tenth, 5),
        gas: U64(MAX_SWAP_GAS_PLACH * TGAS),
    };
    // W31: as the client signs a Rhea sell to NEAR, Rhea unwraps (packages/trade/src/ops.ts:695-696): a native hop
    let rhea_hop = ftc(
        MEME,
        RHEA,
        10u128.pow(30),
        rhea_msg(MEME, "wrap.near", MIN95).replace("\"skip_unwrap_near\":true", "\"skip_unwrap_near\":false"),
        MAX_SWAP_GAS_RHEA,
    );
    // W31: the one StorageDeposit mapRoute keeps on a sell to NEAR is an allowlisted DEX's the route carries
    // (ops.ts:805); wNEAR's and a held input's are dropped (ops.ts:596, :598 with client.ts:2500)
    let rhea_sd = sd(RHEA);
    // W31: a Plach 265 sell to NEAR with the fee hop (LOW): to wNEAR (a final `nep141:wrap.near`, msg.rs:118 a wNEAR
    // hop) and to native NEAR (the router's `SwapSimple -> near, Withdraw near`,
    // packages/trade/fixtures/router/contract_plach_sell.json: a native hop), the latter with Plach's own
    // storage_deposit and register_assets (the account's first Plach trade)
    let plach_sell_hop = |out: &str| {
        ftc(MEME, PLACH, 1_000, plach_msg("nep141:meme.near", out, 1_000, MIN95), MAX_SWAP_GAS_PLACH)
    };
    let plach_reg =
        Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["near".into(), "nep141:meme.near".into()] };
    // W31: a Plach 265 buy through wrap.ft_transfer_call (W25 `w25_plach_265_ft_transfer_call`)
    let plach_wrap_buy = ftc(
        "wrap.near",
        PLACH,
        tenth,
        plach_msg("nep141:wrap.near", "nep141:meme.near", tenth, 5),
        MAX_SWAP_GAS_PLACH,
    );
    // W31: a Nira NEAR-pair trade at MAX_CURVE_GAS 250, the gas the client declares for Nira
    // (packages/trade/src/venues/pads.ts:231 `gasTgas: 250n`, padGas :461)
    let nira = |sell: bool| {
        let t = crate::venues::CurveTrade {
            venue: a(super::v170_frozen::NIRA),
            market: Some("launch1".into()),
            quote: None,
            amount: U128(if sell { 10u128.pow(24) } else { tenth }),
            min_out: U128(if sell { NEAR / 20 } else { 5 }),
            max_out: None,
            gas: U64(crate::venues::MAX_CURVE_GAS * TGAS),
            setup: false,
        };
        if sell {
            Op::CurveSell(t)
        } else {
            Op::CurveBuy(t)
        }
    };
    // W31: the Shards sell as the own source sends it, SHARDS_SELL_GAS 50 (packages/trade/src/shards.ts:46, :440)
    let shards_sell_50 = Op::ShardsSell {
        token: a(SHARDS_T),
        amount: U128(10u128.pow(24)),
        min_out: U128(NEAR),
        gas: U64(50 * TGAS),
    };
    let nearrr = Op::CurveBuy(super::v170_frozen::nearrr_buy());
    let nearrr_tok = format!("tok.{}", super::v170_frozen::NEARRR);
    let dcl_hop = ftc(MEME, DCL, 10u128.pow(30), dcl_sell(MIN95), MAX_SWAP_GAS_DCL);
    let rhea_buy = ftc("wrap.near", RHEA, tenth, rhea_msg("wrap.near", MEME, 5), MAX_SWAP_GAS_RHEA);
    let dcl_buy = ftc(
        "wrap.near",
        DCL,
        tenth,
        json!({"Swap": {"pool_ids": ["wrap.near|meme.near|2000"], "output_token": MEME, "min_output_amount": "5"}})
            .to_string(),
        MAX_SWAP_GAS_DCL,
    );
    let shards_sell = Op::ShardsSell {
        token: a(SHARDS_T),
        amount: U128(10u128.pow(24)),
        min_out: U128(NEAR),
        gas: U64(MAX_SWAP_GAS_SHARDS_SELL * TGAS),
    };
    let shards_buy = Op::ShardsBuy {
        token: a(SHARDS_T),
        amount: U128(tenth),
        min_out: U128(7),
        gas: U64(MAX_SWAP_GAS_SHARDS_BUY * TGAS),
        pay: None,
    };
    let nd = Op::NearDeposit { amount: U128(tenth) };
    // a Kelytra first buy (`setup`: storage + 2 registrations + the round trip from on_kelytra_registered), declaring
    // exactly its plan's gas (kelytra.rs plan: E_GAS below it), with its launch token's StorageDeposit (WP5b Q-E: the
    // setup's GAS_CB_REGISTERED moves with on_kelytra_registered's own term)
    let kel_setup = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(super::v170_frozen::KELYTRA),
        market: Some("0".into()),
        quote: None,
        amount: U128(tenth),
        min_out: U128(5),
        max_out: None,
        gas: U64((crate::venues::GAS_VENUE_STORAGE
            + 2 * crate::venues::kelytra::GAS_REGISTER
            + crate::venues::kelytra::GAS_CB_REGISTERED
            - crate::GAS_CALLBACK)
            * TGAS),
        setup: true,
    });
    let kel_token = format!("t0.{}", super::v170_frozen::KELYTRA);
    // its sell: the launch token in, wNEAR out through the round trip, so the settle may take the fee hop (LOW)
    let kel_sell = |min_out| {
        let Op::CurveBuy(t) = kel_setup.clone() else { unreachable!() };
        Op::CurveSell(crate::venues::CurveTrade { amount: U128(10u128.pow(24)), min_out: U128(min_out), ..t })
    };
    // W39 (C70-35): the wNEAR-paying sells, each with its proceeds' unwrap in the need (RevShare's measure too)
    let rs_sell = |min_out| {
        Op::CurveSell(crate::venues::CurveTrade {
            venue: a(&format!("l0.{REVSHARE}")),
            market: None,
            quote: None,
            amount: U128(1_000),
            min_out: U128(min_out),
            max_out: None,
            gas: U64(REVSHARE_SELL_TGAS * TGAS),
            setup: false,
        })
    };
    let kel_plain_sell = |min_out| {
        let Op::CurveSell(t) = kel_sell(min_out) else { unreachable!() };
        Op::CurveSell(crate::venues::CurveTrade {
            gas: U64(crate::tests::KEL_SELL_TGAS * TGAS),
            setup: false,
            ..t
        })
    };
    vec![
        plain("RevShare sell at 95", RICH, vec![rs_sell(NEAR)]),
        plain("RevShare sell at 95, fee hop", LOW, vec![rs_sell(MIN95)]),
        with_b("RevShare sell at 95, fee hop + builder", LOW, vec![rs_sell(MIN95)]),
        plain("Kelytra sell", RICH, vec![kel_plain_sell(NEAR)]),
        plain("Kelytra sell, fee hop", LOW, vec![kel_plain_sell(MIN95)]),
        plain("Kelytra setup sell", RICH, vec![kel_sell(NEAR)]),
        with_b("Kelytra setup sell + builder", RICH, vec![kel_sell(NEAR)]),
        plain("Kelytra setup sell, fee hop", LOW, vec![kel_sell(MIN95)]),
        plain("Kelytra setup buy", RICH, vec![kel_setup.clone()]),
        with_b(
            "Kelytra setup buy + StorageDeposit + builder",
            RICH,
            vec![
                Op::StorageDeposit { token: a(&kel_token), amount: U128(1_250_000_000_000_000_000_000) },
                kel_setup,
            ],
        ),
        plain("Plach ft_transfer_call at 265", RICH, vec![plach_sell.clone()]),
        with_b("Plach ft_transfer_call at 265 + builder", RICH, vec![plach_sell]),
        plain("Plach deposit_near at 265", RICH, vec![plach_buy.clone()]),
        with_b("Plach deposit_near at 265 + builder", RICH, vec![plach_buy.clone()]),
        plain("Rhea 200 sell, fee hop", LOW, vec![rhea_hop.clone()]),
        plain("Rhea 200 sell, fee hop + StorageDeposit", LOW, vec![rhea_sd.clone(), rhea_hop.clone()]),
        with_b("Rhea 200 sell, fee hop + builder", LOW, vec![rhea_hop.clone()]),
        with_b("Rhea 200 sell, fee hop + builder + StorageDeposit", LOW, vec![rhea_sd, rhea_hop]),
        plain("Plach 265 sell to wNEAR, fee hop", LOW, vec![plach_sell_hop("nep141:wrap.near")]),
        plain(
            "Plach 265 sell to wNEAR, fee hop + StorageDeposit",
            LOW,
            vec![sd("wrap.near"), plach_sell_hop("nep141:wrap.near")],
        ),
        plain("Plach 265 sell to NEAR, fee hop", LOW, vec![plach_sell_hop("near")]),
        plain(
            "Plach 265 sell to NEAR, fee hop + Plach StorageDeposit + PlachRegisterAssets",
            LOW,
            vec![sd(PLACH), plach_reg.clone(), plach_sell_hop("near")],
        ),
        plain("Plach buy wrap.ft_transfer_call at 265", RICH, vec![plach_wrap_buy.clone()]),
        with_b("Plach buy wrap.ft_transfer_call at 265 + builder", RICH, vec![plach_wrap_buy]),
        plain(
            "Plach deposit_near at 265 + PlachRegisterAssets + StorageDeposit",
            RICH,
            vec![sd(MEME), plach_reg.clone(), plach_buy.clone()],
        ),
        plain(
            "Plach deposit_near at 265 + Plach StorageDeposit + PlachRegisterAssets + StorageDeposit",
            RICH,
            vec![sd(PLACH), plach_reg, sd(MEME), plach_buy],
        ),
        // W35 (W31's open): the Nearrr buys (`super::v170_frozen::nearrr_buy`, 235 TGas, venues/factory.rs), as
        // venues_factory.rs lands them (`venues_inflow_is_never_a_refund`: NearWithdraw, StorageDeposit, CurveBuy)
        plain("Nearrr buy alone", RICH, vec![nearrr.clone()]),
        plain("Nearrr buy + StorageDeposit", RICH, vec![sd(&nearrr_tok), nearrr.clone()]),
        plain(
            "Nearrr buy + NearWithdraw + StorageDeposit",
            RICH,
            vec![Op::NearWithdraw { amount: U128(2 * NEAR) }, sd(&nearrr_tok), nearrr],
        ),
        plain("Nira 250 buy", RICH, vec![nira(false)]),
        with_b("Nira 250 buy + builder", RICH, vec![nira(false)]),
        plain("Nira 250 sell", RICH, vec![nira(true)]),
        with_b("Nira 250 sell + builder", RICH, vec![nira(true)]),
        plain(
            "DCL 150 sell, fee hop + 2 StorageDeposit",
            LOW,
            vec![sd(MEME), sd("wrap.near"), dcl_hop.clone()],
        ),
        with_b(
            "DCL 150 sell, fee hop + builder + 2 StorageDeposit",
            LOW,
            vec![sd(MEME), sd("wrap.near"), dcl_hop],
        ),
        with_b(
            "Rhea 200 buy + NearDeposit + 2 StorageDeposit + builder (U1)",
            RICH,
            vec![nd.clone(), sd(MEME), sd("wrap.near"), rhea_buy],
        ),
        with_b(
            "DCL 150 buy + NearDeposit + StorageDeposit + builder (U1)",
            RICH,
            vec![nd.clone(), sd(MEME), dcl_buy],
        ),
        Shape {
            name: "Shards sell at 100",
            shards: true,
            balance: RICH,
            builder: false,
            ops: vec![shards_sell.clone()],
        },
        Shape {
            name: "Shards sell at 100 + builder",
            shards: true,
            balance: RICH,
            builder: true,
            ops: vec![shards_sell],
        },
        Shape {
            name: "Shards sell at 50",
            shards: true,
            balance: RICH,
            builder: false,
            ops: vec![shards_sell_50.clone()],
        },
        Shape {
            name: "Shards sell at 50 + builder",
            shards: true,
            balance: RICH,
            builder: true,
            ops: vec![shards_sell_50],
        },
        Shape {
            name: "Shards buy at 150 + NearDeposit + StorageDeposit + builder",
            shards: true,
            balance: RICH,
            builder: true,
            ops: vec![nd, Op::StorageDeposit { token: a(SHARDS_T), amount: U128(SHARDS_REG) }, shards_buy],
        },
    ]
}

/// Each shape's need at this build's GAS_CALLBACK / GAS_BUILDER, printed for the clients' lane (X70-38: their 300
/// TGas cap moves per TA version): `EDGE name | need | at 300 | room | client attach` (the clients' budget + their
/// margin GAS_OVERHEAD + 10 = need + 10, @nt/facts TaChainGas.executeMargin). The contract takes a transaction's whole gas (1.7.0: MAX_TX_GAS_TGAS
/// 1,000, chain/mod.rs), so every shape still fits there (CTO ruling 8 Nov: the 300 edge is the clients', not a
/// shape loss). At dc8a88645 (GAS_CALLBACK 10) four needed exactly 300: Plach ft_transfer_call and deposit_near at
/// 265, a Rhea 200 hop sell with a StorageDeposit, a Shards sell at 100.
///
/// Not in this loop (it calls the device `execute`, `run_at`): a tax-gated fire (the gate is set only for an order
/// fire, lib.rs:1247-1256), W35's `gas_fit_gated_fires` (an `execute_order` at a chosen view gas, the same search), and
/// a continuation (`execute_order(cont_id)` on a stored route, chain/exec.rs `fire_continuation`), whose sandbox rows
/// land it at E_GAS need - 1 and the attach (layout §11.1): v170_routes.rs `w24_cont_plach_265_*`, `w25_cont_*`,
/// `w31_cont_nira_q_pair_leg_at_the_executor_attach`. W35: the Nearrr buys are in it (`gas_fit_nearrr_buys`).
#[test]
fn gas_fit_shapes_at_the_300_tgas_edge() {
    let mut largest = (0u64, 0u64, String::new());
    for s in shapes() {
        let n = need(&s);
        let attach = n + CLIENT_MARGIN;
        if attach > largest.1 {
            largest = (n, attach, s.name.to_string());
        }
        let r300 = run_at(&s, CLIENT_MAX_TGAS);
        println!(
            "EDGE {} | need {n} TGas | at 300: {r300} | room {} | client attach {attach}",
            s.name,
            CLIENT_MAX_TGAS as i64 - n as i64,
        );
        assert!(n <= crate::chain::MAX_TX_GAS_TGAS, "{}: needs {n} TGas, past the transaction's gas", s.name);
    }
    // W12 (CTO 25 Nov 11:12Z): a 1.7.0 shape may pass 300 (the 1,000 TGas transaction) but never 500, past which
    // forwarding under congestion is unverified (docs/facts/external-facts.md A3); its attach is the need + the
    // client's margin
    let (n, attach, name) = largest;
    println!("EDGE largest | {name} | need {n} TGas | client attach {attach}");
    assert!(attach <= 500, "{name}: attaches {attach} TGas, past 500 (external-facts A3)");
}

/// W35 (W31's open, layout §11.1): the Nearrr buys' needs from the search, against the table's (run + GAS_OVERHEAD
/// 26; the sandbox lands them in venues_factory.rs: `venues_inflow_is_never_a_refund`).
#[test]
fn gas_fit_nearrr_buys() {
    let want = [
        ("Nearrr buy alone", 294),
        ("Nearrr buy + StorageDeposit", 309),
        ("Nearrr buy + NearWithdraw + StorageDeposit", 324),
    ];
    let all = shapes();
    for (name, n) in want {
        let s = all.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no shape {name}"));
        assert_eq!(need(s), n, "{name}: need");
    }
}

/// W39 (C70-35, layout section 11.1): a wNEAR-paying sell's need is its run (the op + its action + the settle
/// callback + its action, + the fee hop) + the proceeds' unwrap (SELL_UNWRAP_TGAS) + RevShare's measure (MEASURE_TGAS)
/// + GAS_OVERHEAD, from the search (E_GAS one TGas under), against the contract's constants.
#[test]
fn gas_fit_wnear_sells() {
    use crate::unwrap::{MEASURE_TGAS, SELL_UNWRAP_TGAS};
    let settle = crate::GAS_PER_ACTION + crate::GAS_CALLBACK + crate::GAS_PER_ACTION;
    let over = crate::policy::GAS_OVERHEAD / TGAS;
    let rs = REVSHARE_SELL_TGAS + settle + SELL_UNWRAP_TGAS + MEASURE_TGAS + over;
    let kel = crate::tests::KEL_SELL_TGAS + settle + SELL_UNWRAP_TGAS + over;
    let want = [
        ("RevShare sell at 95", rs),
        ("RevShare sell at 95, fee hop", rs + crate::GAS_FEE_HOP),
        ("Kelytra sell", kel),
        ("Kelytra sell, fee hop", kel + crate::GAS_FEE_HOP),
    ];
    let all = shapes();
    for (name, n) in want {
        let s = all.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no shape {name}"));
        println!("W39 {name} | need {n} TGas | client attach {}", n + CLIENT_MARGIN);
        assert_eq!(need(s), n, "{name}: need");
    }
}
