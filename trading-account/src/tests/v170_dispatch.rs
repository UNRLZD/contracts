//! v1.7.0 WP5 5d (docs/contracts/ta-final-plan.md §3.3-§3.5, §5.15 CS-I5): the effective config at
//! dispatch time. Item 1 (venues) with the coordinator's requirements A (the fire path admits
//! exactly the venues `get_effective_venues` shows) and B (a switched-off venue never strands an
//! armed stop silently), then limits, features, taxed, 1Click and home, the fee and the relayer
//! key set. Rows of docs/money-flows/config-sync-restrictions.md are named where they apply.
use super::v170_config::{allocated, cfg, eff, sync_at, synced, with_records};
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

/// A context with headroom (the mocked VM resets `storage_usage` per context).
fn cx(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64) {
    cx_gas(pred, pk, deposit, now, 300);
}

/// `cx` at `tgas` prepaid (a device call's prepay counts toward the daily cap).
fn cx_gas(pred: &str, pk: Option<PublicKey>, deposit: u128, now: u64, tgas: u64) {
    let mut b = VMContextBuilder::new();
    b.current_account_id(me())
        .predecessor_account_id(a(pred))
        .signer_account_id(a(pred))
        .attached_deposit(NearToken::from_yoctonear(deposit))
        .account_balance(NearToken::from_yoctonear(20 * NEAR))
        .block_timestamp(now)
        .storage_usage(200_000)
        .prepaid_gas(Gas::from_tgas(tgas));
    if let Some(pk) = pk {
        b.signer_account_pk(pk);
    }
    testing_env!(b.build());
}

fn device(now: u64) {
    cx(me().as_str(), None, 0, now);
}

fn relayer(now: u64) {
    cx(me().as_str(), Some(auto_pk()), 0, now);
}

fn owner(now: u64) {
    cx("owner.near", None, 1, now);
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

/// The three base venues of `new_account`, the automation key installed, the fixed allocation made.
fn account() -> TradingAccount {
    let mut c = new_account();
    owner(T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    allocated();
    c
}

fn plach_sell(program: &str, min: u128) -> String {
    json!({"operations": [
        {"SwapSimple": {"dex_id": program, "message": "AAAAAQ==", "asset_in": "nep141:meme.near",
            "asset_out": "nep141:wrap.near", "amount": {"Amount": {"ExactIn": "1000"}}, "constraint": min.to_string()}},
        {"Withdraw": {"asset_id": "nep141:wrap.near", "amount": {"Full": {"at_least": min.to_string()}},
            "to": null, "rescue_address": null}}
    ]})
    .to_string()
}

/// A sell of 1000 MEME for at least 5 wNEAR through `venue`, at `gas` TGas.
fn sell_via_gas(venue: &str, gas: u64) -> Vec<Op> {
    let msg = match venue {
        RHEA => rhea_msg(MEME, "wrap.near", 5),
        DCL => json!({"Swap": {"pool_ids": ["meme.near|wrap.near|2000"], "output_token": "wrap.near",
            "min_output_amount": "5"}})
        .to_string(),
        _ => plach_sell(SEED, 5),
    };
    vec![Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(venue),
        amount: U128(1000),
        msg,
        gas: U64(gas * TGAS),
    }]
}

fn sell_via(venue: &str) -> Vec<Op> {
    sell_via_gas(venue, 150)
}

/// A stop-loss sell order on `dexes`, placed by the device.
fn place(c: &mut TradingAccount, dexes: &[&str], now: u64) -> u64 {
    device(now);
    c.place_order(
        a(MEME),
        a("wrap.near"),
        U128(1000),
        U128(5),
        r#"{"kind":"sl"}"#.into(),
        U64(T0 + 30 * DAY),
        dexes.iter().map(|d| a(d)).collect(),
    )
    .0
}

fn try_place(c: &mut TradingAccount, dexes: &[&str], now: u64) -> String {
    outcome(|| {
        place(c, dexes, now);
    })
}

/// A fire of order `id` through `ops`, by the relayer (`by_relayer`) or the device.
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

/// A device trade (not an order).
fn trade(c: &mut TradingAccount, ops: Vec<Op>, now: u64) -> String {
    trade_at(c, ops, now, 300)
}

/// `trade` at `tgas` prepaid.
fn trade_at(c: &mut TradingAccount, ops: Vec<Op>, now: u64, tgas: u64) -> String {
    cx_gas(me().as_str(), None, 0, now, tgas);
    outcome(|| {
        c.execute(
            crate::tests::out_regs(c, None, ops),
            format!("t{now}"),
            U64(now + 60 * NS_PER_SEC),
            U128(2 * NEAR),
        )
    })
}

/// A platform restriction in force: the venue's `flag` off in `px` (what a sync of an active
/// restriction writes).
fn restrict(index: usize, flag: usize) {
    with_records(|r| r.px.get_or_insert_with(|| Px::empty(0)).set_venue_off(index, flag));
}

fn off(venue: &str, flag: &str) -> String {
    format!("E_VENUE_OFF:{venue}:{flag}")
}

// ======================= item 1: venues, requirement B =======================

/// Requirement B, test 1 (V13, E8): an armed stop whose `dexes` list two venues fires through the
/// second when the first is switched off; a fire through the first is refused by name.
#[test]
fn b_armed_stop_fires_through_the_second_venue_when_the_first_is_off() {
    let mut c = account();
    let id = place(&mut c, &[RHEA, DCL], T0 + 1);
    let id2 = place(&mut c, &[RHEA, DCL], T0 + 1);
    restrict(0, VF_ENABLED);
    assert_eq!(fire(&mut c, id, sell_via(RHEA), true, T0 + 2), off(RHEA, "enabled"));
    assert_eq!(fire(&mut c, id2, sell_via(DCL), true, T0 + 3), "ok");
}

/// Requirement B, test 2: an armed stop whose only venue is off is refused with the named error,
/// flag by flag: `relayer` off refuses relayer fires (a device fire still runs), `enabled` off
/// refuses every fire.
#[test]
fn b_only_venue_off_is_refused_with_the_named_error() {
    let mut c = account();
    let ids: Vec<u64> = (0..3).map(|i| place(&mut c, &[DCL], T0 + 1 + i)).collect();
    restrict(1, VF_RELAYER);
    assert_eq!(fire(&mut c, ids[0], sell_via(DCL), true, T0 + 5), off(DCL, "relayer"));
    assert_eq!(fire(&mut c, ids[1], sell_via(DCL), false, T0 + 6), "ok", "a device fire (tab runner)");
    restrict(1, VF_ENABLED);
    assert_eq!(fire(&mut c, ids[2], sell_via(DCL), false, T0 + 7), off(DCL, "enabled"));
}

/// Requirement B / V9: recovery runs on a switched-off venue (DexWithdraw on Rhea and DCL,
/// PlachWithdraw, a Plach asset registration: 1 yocto, no funds), and the order can always be
/// cancelled. A DCL registration is gone on every venue, on or off (DCL240-1: `E_BAD_OP`).
#[test]
fn v9_recovery_runs_on_a_switched_off_venue() {
    let mut c = account();
    let id = place(&mut c, &[DCL], T0 + 1);
    for i in 0..3 {
        restrict(i, VF_ENABLED);
    }
    let rec = vec![
        Op::DexWithdraw { dex: a(RHEA), token: a(MEME), amount: None },
        Op::DexWithdraw { dex: a(DCL), token: a(MEME), amount: Some(U128(5)) },
        Op::PlachWithdraw { dex: a(PLACH), asset_id: "nep141:meme.near".into(), amount: None },
    ];
    assert_eq!(trade(&mut c, rec, T0 + 2), "ok");
    assert_eq!(trade(&mut c, vec![Op::DexStorageDeposit { dex: a(DCL) }], T0 + 3), "E_BAD_OP");
    let reg = Op::PlachRegisterAssets { dex: a(PLACH), asset_ids: vec!["nep141:meme.near".into()] };
    assert_eq!(trade(&mut c, vec![reg], T0 + 4), "ok");
    device(T0 + 5);
    assert_eq!(outcome(|| c.cancel_order(U64(id))), "ok");
}

/// Each flag gates its own use (plan §3.4): `enabled` every trade, `orderable` a new order only
/// (an order placed before keeps firing, L3/L4), `relayer` relayer fires only.
#[test]
fn each_flag_gates_its_own_use() {
    let mut c = account();
    let before = place(&mut c, &[DCL], T0 + 1);
    restrict(1, VF_ORDERABLE);
    assert_eq!(try_place(&mut c, &[DCL], T0 + 2), off(DCL, "orderable"));
    assert_eq!(try_place(&mut c, &[RHEA], T0 + 3), "ok");
    assert_eq!(fire(&mut c, before, sell_via(DCL), true, T0 + 4), "ok", "placed before: keeps firing");
    assert_eq!(trade(&mut c, sell_via(DCL), T0 + 5), "ok", "a device trade");
    restrict(0, VF_RELAYER);
    assert_eq!(trade(&mut c, sell_via(RHEA), T0 + 6), "ok", "relayer off: the device still trades");
    restrict(2, VF_ENABLED);
    assert_eq!(trade(&mut c, sell_via(PLACH), T0 + 7), off(PLACH, "enabled"));
    assert_eq!(try_place(&mut c, &[PLACH], T0 + 8), off(PLACH, "enabled"));
}

/// F16, F17, R10 at dispatch: a device switch-off refuses the device's own trades; an owner allow
/// answers a platform switch-off (all four flags, §7.1 F6); an owner switch-off refuses.
#[test]
fn overrides_apply_at_dispatch() {
    let mut c = account();
    let ids: Vec<u64> = (0..2).map(|i| place(&mut c, &[DCL], T0 + 1 + i)).collect();
    device(T0 + 3);
    c.execute(vec![Op::DisableVenue { id: a(RHEA), off: true }], "d1".into(), U64(T0 + DAY), U128(0));
    assert_eq!(trade(&mut c, sell_via(RHEA), T0 + 4), off(RHEA, "enabled"));
    // the platform switches DCL off for relayer fires; the owner allows it for this account
    restrict(1, VF_RELAYER);
    owner(T0 + 5);
    c.owner_venue_override(a(DCL), OverrideState::Enabled, Some(U64(0)));
    assert_eq!(fire(&mut c, ids[0], sell_via(DCL), true, T0 + 6), "ok", "the owner's allow");
    owner(T0 + 7);
    c.owner_venue_override(a(DCL), OverrideState::Disabled, None);
    assert_eq!(fire(&mut c, ids[1], sell_via(DCL), true, T0 + 8), off(DCL, "enabled"));
}

/// Plan §3.4 `max_gas_tgas`: the default is 1.6.0's per-kind cap (DCL 150 TGas refuses 151); an
/// applied raise lets a swap attach more (up to the family ceiling), and a restriction lowers it
/// back (composed by min).
#[test]
fn max_gas_tgas_applies_at_dispatch() {
    let mut c = account();
    assert_eq!(trade(&mut c, sell_via_gas(DCL, 151), T0 + 1), "E_GAS", "1.6.0's DCL cap");
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        let mut s = VenueSpec::default_for(DexKind::RheaDcl, None);
        s.max_gas_tgas = 200;
        pc.atoms.push((ItemKey::new(S_VENUES, 0, DCL), Val::Venue(Some(Box::new(s)))));
    });
    assert_eq!(trade(&mut c, sell_via_gas(DCL, 200), T0 + 2), "ok", "an applied raise");
    assert_eq!(trade(&mut c, sell_via_gas(DCL, 201), T0 + 3), "E_GAS");
    with_records(|r| {
        r.px.as_mut().unwrap().patch(1, VP_MAX_GAS, 160);
    });
    assert_eq!(trade(&mut c, sell_via_gas(DCL, 161), T0 + 4), "E_GAS", "a restriction lowers it");
    assert_eq!(trade(&mut c, sell_via_gas(DCL, 160), T0 + 5), "ok");
}

/// A Plach NEAR buy (`deposit_near`) of MEME through `program`.
fn plach_near_buy(program: &str) -> Op {
    Op::PlachDepositNear {
        dex: a(PLACH),
        amount: U128(NEAR / 100),
        msg: json!({"operations": [
            {"SwapSimple": {"dex_id": program, "message": "AAAAAQ==", "asset_in": "near",
                "asset_out": "nep141:meme.near", "amount": {"Amount": {"ExactIn": "10"}}, "constraint": "7"}},
            {"Withdraw": {"asset_id": "nep141:meme.near", "amount": {"Full": {"at_least": "7"}},
                "to": null, "rescue_address": null}}
        ]})
        .to_string(),
        gas: U64(150 * TGAS),
    }
}

/// V12: a Plach program a restriction removed is refused on every Plach path (`E_PROGRAM_OFF`);
/// another program the entry lists still trades. v1.7 (WP6, P-02): one it doesn't list is refused
/// too (the pin).
#[test]
fn v12_removed_plach_program_refused() {
    let mut c = account();
    let id = place(&mut c, &[PLACH], T0 + 1);
    with_records(|r| {
        r.px.as_mut().unwrap().remove_program(env::sha256_array(SEED.as_bytes()));
    });
    let code = format!("E_PROGRAM_OFF:{SEED}");
    assert_eq!(trade(&mut c, sell_via(PLACH), T0 + 2), code);
    assert_eq!(fire(&mut c, id, sell_via(PLACH), true, T0 + 3), code);
    assert_eq!(trade(&mut c, vec![plach_near_buy(SEED)], T0 + 4), code);
    let other = sell_via(PLACH)
        .into_iter()
        .map(|op| match op {
            Op::FtTransferCall { token, receiver_id, amount, gas, .. } => {
                Op::FtTransferCall { token, receiver_id, amount, msg: plach_sell("other.near/xyk", 5), gas }
            }
            x => x,
        })
        .collect::<Vec<Op>>();
    assert_eq!(trade(&mut c, other.clone(), T0 + 5), "E_PROGRAM_OFF:other.near/xyk", "P-02: not listed");
    with_records(|r| {
        let pc = r.pc.as_mut().unwrap();
        let mut s = VenueSpec::default_for(DexKind::Plach, None);
        s.programs = vec![SEED.into(), "other.near/xyk".into()];
        pc.atoms.push((ItemKey::new(S_VENUES, 0, PLACH), Val::Venue(Some(Box::new(s)))));
    });
    assert_eq!(trade(&mut c, other, T0 + 6), "ok", "listed by the entry");
}

/// Requirement B: the sync event names the venues a sync switched off (and back on), flag by
/// flag, so the executor and the engine tell the user (E8, V13) without a second read.
#[test]
fn b_sync_event_names_switched_off_venues() {
    let mut c = account();
    let r = json!([{"at": "3", "venues": {"id": DCL, "enabled": false}},
                   {"at": "3", "venues": {"id": RHEA, "relayer": false}}]);
    sync_at(&mut c, &cfg(3, json!({}), r), 0, T0 + 1);
    let d = synced();
    let off: Vec<&str> =
        d["venues_off"].as_array().expect("venues_off").iter().filter_map(|x| x.as_str()).collect();
    assert_eq!(off, vec![format!("{RHEA}:relayer"), format!("{DCL}:enabled")]);
    sync_at(&mut c, &cfg(4, json!({}), json!([])), 0, T0 + 2);
    let d = synced();
    assert_eq!(d["venues_off"], json!([]));
    assert_eq!(d["venues_on"].as_array().map(|a| a.len()), Some(2), "{d}");
}

// ======================= item 1: venues, requirement A =======================

/// Requirement A: the view the 24/7 lane reads in `packages/fire-terms` (§2 item 4: `dexes ∩` these
/// venues at h). One row per base entry, switched-off ones included, with the four flags exactly
/// as the fire path reads them.
#[test]
fn a_get_effective_venues_shape() {
    let c = account();
    let v = serde_json::to_value(c.get_effective_venues()).unwrap();
    let row = |id: &str, i: u16, family: Value, gas: u32| {
        json!({"id": id, "index": i, "family": family, "matches": "exact", "enabled": true,
            "orderable": true, "chain_leg": true, "relayer": true, "max_gas_tgas": gas, "leg2_min_gas_tgas": 0,
            "removed": false})
    };
    assert_eq!(
        v,
        json!([
            row(RHEA, 0, json!("RheaClassic"), 200),
            row(DCL, 1, json!("RheaDcl"), 150),
            row(PLACH, 2, json!("Plach"), 265)
        ])
    );
    restrict(1, VF_RELAYER);
    let v = serde_json::to_value(c.get_effective_venues()).unwrap();
    assert_eq!((v[1]["relayer"].clone(), v[1]["enabled"].clone()), (json!(false), json!(true)));
}

/// Requirement A over the 5b-5c fixtures (real syncs and doors, not record writes): after each step
/// (a restriction, an escalation, a kept unreadable restriction, an applied narrowing section, an
/// owner allow, a device switch-off, an owner switch-off, the lift of everything), a relayer fire
/// through each venue is admitted exactly when `get_effective_venues` shows it `enabled` and
/// `relayer`, and a refusal names the first flag the view shows off.
#[test]
fn a_fire_path_admits_the_view_after_real_syncs() {
    let mut c = account();
    let steps = 8u64;
    let mut orders: Vec<Vec<u64>> = vec![vec![]; 3];
    for (i, v) in [RHEA, DCL, PLACH].into_iter().enumerate() {
        for k in 0..steps {
            orders[i].push(place(&mut c, &[v], T0 + 1 + i as u64 * steps + k));
        }
    }
    let t = T0 + 100;
    let r = |at: &str, body: Value| json!({"at": at, "venues": body});
    for step in 0..steps {
        let now = t + step * 10;
        match step {
            0 => sync_at(
                &mut c,
                &cfg(3, json!({}), json!([r("3", json!({"id": DCL, "enabled": false}))])),
                0,
                now,
            ),
            1 => sync_at(
                &mut c,
                &cfg(
                    4,
                    json!({}),
                    json!([
                        r("3", json!({"id": DCL, "enabled": false})),
                        r("4", json!({"id": RHEA, "relayer": false}))
                    ]),
                ),
                0,
                now,
            ),
            // an unreadable body keeps the venues overlay applied (5b as built 4)
            2 => sync_at(
                &mut c,
                &cfg(5, json!({}), json!([r("5", json!({"id": PLACH, "max_gas_tgas": "x"}))])),
                0,
                now,
            ),
            // an applied narrowing of the venues section (a published entry with relayer off)
            3 => sync_at(
                &mut c,
                &cfg(6, json!({"venues": [{"id": PLACH, "relayer": false}]}), json!([])),
                NEAR,
                now,
            ),
            4 => {
                owner(now);
                c.owner_venue_override(a(PLACH), OverrideState::Enabled, Some(U64(6)));
            }
            5 => {
                device(now);
                c.execute(
                    vec![Op::DisableVenue { id: a(RHEA), off: true }],
                    format!("dv{now}"),
                    U64(now + DAY),
                    U128(0),
                );
            }
            6 => {
                owner(now);
                c.owner_venue_override(a(RHEA), OverrideState::Disabled, None);
            }
            _ => {
                sync_at(&mut c, &cfg(7, json!({}), json!([])), 0, now);
                owner(now + 1);
                c.owner_venue_override(a(RHEA), OverrideState::Platform, None);
            }
        }
        let view = c.get_effective_venues();
        for (i, v) in [RHEA, DCL, PLACH].into_iter().enumerate() {
            let row = view.iter().find(|x| x.id.as_str() == v).unwrap();
            let want = match (row.enabled, row.relayer) {
                (true, true) => "ok".to_string(),
                (false, _) => off(v, "enabled"),
                (true, false) => off(v, "relayer"),
            };
            let got = fire(&mut c, orders[i][step as usize], sell_via(v), true, now + 2 + i as u64);
            assert_eq!(got, want, "step {step}: {v} {:?}", row.enabled);
        }
    }
}

/// One account state for the property: per base venue, the overlay's four flags (`px`, bits), the
/// override (`po`: platform, owner on, owner off, device off) and the applied entry's flags (`pc`).
#[derive(Clone, Debug)]
struct VState {
    px: u8,
    ovr: u8,
    pc: u8,
}

fn apply(states: &[VState]) {
    with_records(|r| {
        let px = r.px.get_or_insert_with(|| Px::empty(0));
        let po = r.po.get_or_insert_with(Po::default);
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        for (i, (st, (id, kind))) in states
            .iter()
            .zip([
                (RHEA, DexKind::RheaClassic),
                (DCL, DexKind::RheaDcl),
                (PLACH, DexKind::Plach),
                (SHARDS_F, DexKind::ShardsToken),
            ])
            .enumerate()
        {
            for flag in 0..4 {
                if st.px & (1 << flag) != 0 {
                    px.set_venue_off(i, flag);
                }
            }
            po.set_venue(i, st.ovr & 3);
            let mut s = VenueSpec::default_for(kind, None);
            (s.enabled, s.orderable, s.chain_leg, s.relayer) =
                (st.pc & 1 == 0, st.pc & 2 == 0, st.pc & 4 == 0, st.pc & 8 == 0);
            pc.atoms.retain(|(k, _)| k.key != id);
            pc.atoms.push((ItemKey::new(S_VENUES, 0, id), Val::Venue(Some(Box::new(s)))));
        }
    });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Requirement A: for random overlays, overrides and applied entries, a relayer fire through a
    /// venue is admitted exactly when the view shows it `enabled` and `relayer`, and a refusal names
    /// the first flag the view shows off (`enabled`, then `relayer`). Review m1: with a label row
    /// (Shards, `matches: "label"`): its token's fire reads the factory's row, and the refusal names
    /// the token and the row.
    #[test]
    fn a_fire_path_admits_exactly_the_view(
        states in proptest::collection::vec((0u8..16, 0u8..4, 0u8..16).prop_map(|(px, ovr, pc)| VState { px, ovr, pc }), 4)
    ) {
        let mut c = account_all();
        let mut ids: Vec<u64> = [RHEA, DCL, PLACH].iter().enumerate().map(|(i, v)| place(&mut c, &[v], T0 + 1 + i as u64)).collect();
        ids.push(place_shards_sell_order(&mut c, T0 + 4));
        apply(&states);
        let view = c.get_effective_venues();
        for (i, (row_id, v)) in [(RHEA, RHEA), (DCL, DCL), (PLACH, PLACH), (SHARDS_F, SHARDS_T)].into_iter().enumerate() {
            let row = view.iter().find(|r| r.id.as_str() == row_id).expect("a row per base venue");
            prop_assert_eq!(row.matches.as_str(), if i == 3 { "label" } else { "exact" });
            let named = |flag: &str| if i == 3 { off_row(v, flag, row_id) } else { off(v, flag) };
            let want = match (row.enabled, row.relayer) {
                (true, true) => "ok".to_string(),
                (false, _) => named("enabled"),
                (true, false) => named("relayer"),
            };
            let ops = if i == 3 { vec![shards_sell_op(SHARDS_T, 10, NEAR)] } else { sell_via(v) };
            let got = fire(&mut c, ids[i], ops, true, T0 + 10 + i as u64);
            prop_assert_eq!(got, want, "{} {:?}", v, states[i]);
        }
    }
}

// ======================= review m1: a test for every wired venue check =======================

const UMBRA: &str = "umbrafun.near";
const UMBRA_T: &str = "apple.umbrafun.near";
const KELYTRA: &str = "exchange.kelytradevs.near";

/// Review nit 4: a label venue's refusal names the token the op traded and the factory row whose
/// flag is off (`config_synced.venues_off` names the row).
fn off_row(venue: &str, flag: &str, row: &str) -> String {
    format!("E_VENUE_OFF:{venue}:{flag}:{row}")
}

/// `account()` with three more base venues: Shards (index 3, by label), Umbra (index 4, a
/// token-held curve, by label) and Kelytra (index 5, exact).
fn account_all() -> TradingAccount {
    ctx("tt.near", 0, NEAR, T0);
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    ctx("tt.near", 0, NEAR, T0);
    let dexes = [
        (RHEA, DexKind::RheaClassic),
        (DCL, DexKind::RheaDcl),
        (PLACH, DexKind::Plach),
        (SHARDS_F, DexKind::ShardsToken),
        (UMBRA, DexKind::TokenCurve(crate::venues::TokenPad::Umbra)),
        (KELYTRA, DexKind::Kelytra),
    ];
    let mut c = TradingAccount::init(
        a("owner.near"),
        FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
        caps(2 * NEAR, 5 * NEAR),
        dexes.iter().map(|(id, kind)| Dex { id: a(id), kind: *kind }).collect(),
        a("wrap.near"),
        None,
        None,
        None,
    );
    owner(T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    allocated();
    c
}

/// A Shards sell order (10 tokens for at least 1 NEAR), placed by the device.
fn place_shards_sell_order(c: &mut TradingAccount, now: u64) -> u64 {
    device(now);
    c.place_order(
        a(SHARDS_T),
        a("wrap.near"),
        U128(10),
        U128(NEAR),
        "{}".into(),
        U64(T0 + 30 * DAY),
        vec![a(SHARDS_T)],
    )
    .0
}

fn umbra(amount: u128, min_out: u128) -> crate::venues::CurveTrade {
    crate::venues::CurveTrade {
        venue: a(UMBRA_T),
        market: None,
        quote: None,
        amount: U128(amount),
        min_out: U128(min_out),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    }
}

/// lib.rs ShardsBuy: the token's row (the Shards factory, by label) must be on.
#[test]
fn m1_shards_buy_needs_its_venue_on() {
    let mut c = account_all();
    restrict(3, VF_ENABLED);
    let got = trade(&mut c, shards_buy_ops(SHARDS_T, NEAR / 10, 5), T0 + 1);
    assert_eq!(got, off_row(SHARDS_T, "enabled", SHARDS_F));
}

/// lib.rs ShardsSell: the token's row must be on.
#[test]
fn m1_shards_sell_needs_its_venue_on() {
    let mut c = account_all();
    restrict(3, VF_ENABLED);
    let got = trade(&mut c, vec![shards_sell_op(SHARDS_T, 10, NEAR)], T0 + 1);
    assert_eq!(got, off_row(SHARDS_T, "enabled", SHARDS_F));
}

/// lib.rs CurveBuy / CurveSell: the curve's row (here a token-held curve, by label) must be on.
#[test]
fn m1_curve_buy_and_sell_need_their_venue_on() {
    let mut c = account_all();
    restrict(4, VF_ENABLED);
    let want = off_row(UMBRA_T, "enabled", UMBRA);
    assert_eq!(trade(&mut c, vec![Op::CurveBuy(umbra(NEAR / 10, 3))], T0 + 1), want, "a buy");
    assert_eq!(trade(&mut c, vec![Op::CurveSell(umbra(50, 7))], T0 + 2), want, "a sell");
}

/// lib.rs CurveClaim: a Kelytra deposit sends new funds in, so its venue must be on; a withdraw
/// brings funds back and runs on a switched-off venue (V9).
#[test]
fn m1_kelytra_deposit_needs_its_venue_on() {
    use crate::venues::{ClaimAction, CurveClaim};
    let mut c = account_all();
    restrict(5, VF_ENABLED);
    let claim = |action, amount| CurveClaim {
        venue: a(KELYTRA),
        action,
        market: None,
        token: Some(a("wrap.near")),
        amount: Some(U128(amount)),
    };
    let deposit = vec![
        Op::NearDeposit { amount: U128(NEAR / 10) },
        Op::CurveClaim(claim(ClaimAction::KelytraDeposit, NEAR / 10)),
    ];
    assert_eq!(trade(&mut c, deposit, T0 + 1), off(KELYTRA, "enabled"));
    assert_eq!(trade(&mut c, vec![Op::CurveClaim(claim(ClaimAction::KelytraWithdraw, 5))], T0 + 2), "ok");
}

/// lib.rs PlachDepositNear: a Plach NEAR buy needs its venue on.
#[test]
fn m1_plach_deposit_near_needs_its_venue_on() {
    let mut c = account();
    restrict(2, VF_ENABLED);
    assert_eq!(trade(&mut c, vec![plach_near_buy(SEED)], T0 + 1), off(PLACH, "enabled"));
}

/// Review nit 2: `get_venues` (the applied table, plan §3.4) marks the entries no dispatch reads.
/// 5e: an overlay entry is dispatchable once its callbacks carry a frozen spec (`pool.near`: a
/// trade through it is planned and sent); one this code can't plan (here a `token_rule` on a DEX
/// family) stays `dispatchable: false`, and a trade through it is E_BAD_DEX, as 1.6.0.
/// `get_effective_venues` is the dispatch truth.
#[test]
fn nit2_get_venues_marks_overlay_entries_not_dispatchable() {
    let mut c = account();
    let (pool, ruled) = ("pool.near", "ruled.near");
    with_records(|r| {
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        let s = VenueSpec::default_for(DexKind::RheaClassic, Some(0));
        pc.atoms.push((ItemKey::new(S_VENUES, 0, pool), Val::Venue(Some(Box::new(s)))));
        let mut s = VenueSpec::default_for(DexKind::RheaClassic, Some(1));
        s.token_rule = Some(TokenRule { under: vec![a("tkn.near")], exact: vec![] });
        pc.atoms.push((ItemKey::new(S_VENUES, 0, ruled), Val::Venue(Some(Box::new(s)))));
    });
    let v = serde_json::to_value(c.get_venues()).unwrap();
    let rows: Vec<(String, Value)> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["id"].as_str().unwrap().to_string(), r["dispatchable"].clone()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (RHEA.to_string(), json!(true)),
            (DCL.to_string(), json!(true)),
            (PLACH.to_string(), json!(true)),
            (pool.to_string(), json!(true)),
            (ruled.to_string(), json!(false))
        ]
    );
    let swap = |venue: &str| {
        vec![Op::FtTransferCall {
            token: a(MEME),
            receiver_id: a(venue),
            amount: U128(1000),
            msg: rhea_msg(MEME, "wrap.near", 5),
            gas: U64(100 * TGAS),
        }]
    };
    assert_eq!(trade(&mut c, swap(pool), T0 + 1), "ok");
    assert!(get_created_receipts().iter().any(|r| r.receiver_id == a(MEME)), "the swap is sent");
    assert_eq!(trade(&mut c, swap(ruled), T0 + 2), "E_BAD_DEX");
}

/// Review nit 5: a leg-2 gas floor above what a Chain's leg 2 can ever declare (v1.7 WP3: the largest
/// family ceiling, 265; 1.6.0's 265 TGas Chain budget made it 165) is refused at the sync
/// (`over_ceiling`), never applied as a hidden switch-off; so is an applied entry whose floor is above
/// its own `max_gas_tgas`.
#[test]
fn nit5_leg2_floor_above_the_leg2_budget_is_refused() {
    let mut c = account();
    let r = json!([{"at": "3", "venues": {"id": DCL, "leg2_min_gas_tgas": 266}}]);
    sync_at(&mut c, &cfg(3, json!({}), r), 0, T0 + 1);
    let d = synced();
    let name = format!("restrict:venues:{DCL}@3");
    assert_eq!(super::v170_config::refused(&d, &name).as_deref(), Some("over_ceiling"), "{d}");
    let row = c.get_effective_venues().into_iter().find(|v| v.id.as_str() == DCL).unwrap();
    assert_eq!(row.leg2_min_gas_tgas, 0);
    let r = json!([{"at": "4", "venues": {"id": DCL, "leg2_min_gas_tgas": 165}}]);
    sync_at(&mut c, &cfg(4, json!({}), r), 0, T0 + 2);
    let row = c.get_effective_venues().into_iter().find(|v| v.id.as_str() == DCL).unwrap();
    assert_eq!(row.leg2_min_gas_tgas, 150, "at most the venue's own max_gas_tgas");
    let mut s = VenueSpec::default_for(DexKind::RheaDcl, None);
    s.leg2_min_gas_tgas = s.max_gas_tgas + 1;
    assert_eq!(s.check(), Err("over_ceiling"), "an applied entry's floor above its own cap");
    s.leg2_min_gas_tgas = s.max_gas_tgas;
    assert_eq!(s.check(), Ok(()));
}

/// Review nit 8 (plan §3.7, K2): order ids 2^62..2^63 are reserved for a future copy-trade role:
/// no current role fires one (an order a later version stored there, after a downgrade), and a
/// placement never takes one (sequential ids from 1 can't reach them; a counter there is refused).
#[test]
fn nit8_copy_trade_order_ids_are_refused_for_current_roles() {
    let mut c = account();
    let id = place(&mut c, &[DCL], T0 + 1);
    let copy = 1u64 << 62;
    device(T0 + 2);
    let rec = env::storage_read(&crate::order_key(id)).unwrap();
    env::storage_write(&crate::order_key(copy), &rec);
    let mut index = crate::order_index();
    index.push((copy, T0 + 30 * DAY));
    crate::set_order_index(&index);
    assert_eq!(fire(&mut c, copy, sell_via(DCL), true, T0 + 3), "E_NO_ORDER", "the relayer");
    assert_eq!(fire(&mut c, copy, sell_via(DCL), false, T0 + 4), "E_NO_ORDER", "the device");
    device(T0 + 5);
    env::storage_write(b"on", &copy.to_le_bytes());
    assert_eq!(try_place(&mut c, &[DCL], T0 + 5), "E_ORDER_ID");
}

// ======================= item 2: limits =======================

/// Writes the applied value of limit `i` (as a sync that applied a published limit leaves it).
fn applied_limit(i: usize, v: u128) {
    with_records(|r| {
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        pc.atoms.retain(|(k, _)| !(k.section == S_LIMITS && k.field == i as u8));
        pc.atoms.push((ItemKey::new(S_LIMITS, i as u8, ""), Val::Num(v)));
    });
}

fn place_meta(c: &mut TradingAccount, meta: String, expires: u64, now: u64) -> String {
    device(now);
    outcome(|| {
        c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), meta, U64(expires), vec![a(DCL)]);
    })
}

/// WP6 (T15 removed, docs/contracts/ta-170-time-rules.md): `max_order_ttl_days` is no limit any more: a
/// placement takes any expiry after now (tests/v170_wp6.rs `t15_an_order_expires_whenever_its_owner_says`); an
/// applied value left in its retired slot by older records binds nothing.
#[test]
fn limits_order_ttl_is_retired() {
    let mut c = account();
    let t = T0 + 1;
    applied_limit(L_RETIRED_ORDER_TTL, 90);
    with_records(|r| r.px.as_mut().unwrap().limits[L_RETIRED_ORDER_TTL] = 90);
    assert_eq!(place_meta(&mut c, "{}".into(), t + 400 * DAY, t), "ok");
    assert_eq!(place_meta(&mut c, "{}".into(), u64::MAX, t), "ok");
}

/// O-07 / O-08 (plan §3.5 defaults): `max_open_orders` and `max_trigger_meta` read the effective
/// limit: 256 orders (C70-29) and 512 B by default (1.6.0: 64, 256), an applied raise up to the ceilings,
/// a restriction down to the floors.
#[test]
fn limits_open_orders_and_trigger_meta_read_the_effective_limit() {
    let mut c = account();
    let far = T0 + 30 * DAY;
    let meta = LIMITS[L_MAX_TRIGGER_META].default as usize;
    assert_eq!(place_meta(&mut c, "x".repeat(meta), far, T0 + 1), "ok");
    assert_eq!(place_meta(&mut c, "x".repeat(meta + 1), far, T0 + 1), "E_BAD_ORDER");
    applied_limit(L_MAX_TRIGGER_META, 1_024);
    assert_eq!(place_meta(&mut c, "x".repeat(1_024), far, T0 + 1), "ok", "an applied raise");
    with_records(|r| r.px.as_mut().unwrap().limits[L_MAX_OPEN_ORDERS] = 64);
    for i in 2..64 {
        assert_eq!(place_meta(&mut c, "{}".into(), far, T0 + 1 + i as u64), "ok", "order {i}");
    }
    assert_eq!(place_meta(&mut c, "{}".into(), far, T0 + 100), "E_ORDER_LIMIT", "a restriction to the floor");
}

/// C70-29 (docs/contracts/1.7.0-inventory.md §7, decided 4 Nov): open orders default 256, ceiling 1,024. A
/// default account holds 256 live orders and refuses the 257th; with the limit applied at its ceiling it holds
/// 1,024 and refuses the 1,025th; past the ceiling a value is refused, never clamped. Red at 1cab637f3
/// (128 / 64 / 256): order 129. The placements move a day every 128 (each charges the device's 30 TGas
/// prepay to the daily gas cap).
#[test]
fn c70_29_open_orders_default_256_ceiling_1024() {
    let mut c = account();
    let far = T0 + 365 * DAY;
    let mut now = T0;
    let mut fill = |c: &mut TradingAccount, from: u64, to: u64| {
        for n in from..=to {
            if n % 128 == 1 {
                now += DAY;
            }
            assert_eq!(try_exp(c, far, now), "ok", "order {n}");
        }
        now
    };
    let t = fill(&mut c, 1, 256);
    assert_eq!(try_exp(&mut c, far, t), "E_ORDER_LIMIT", "the default: 256 live");
    assert_eq!(check_limit(L_MAX_OPEN_ORDERS, 1_024), Ok(()));
    assert_eq!(check_limit(L_MAX_OPEN_ORDERS, 1_025), Err("over_ceiling"));
    assert_eq!(check_limit(L_MAX_OPEN_ORDERS, 63), Err("under_floor"));
    applied_limit(L_MAX_OPEN_ORDERS, 1_024);
    let t = fill(&mut c, 257, 1_024);
    assert_eq!(crate::order_index().len(), 1_024);
    assert_eq!(try_exp(&mut c, far, t), "E_ORDER_LIMIT", "the ceiling: 1,024 live");
}

/// C70-29: `get_orders` pages by an id cursor. No arguments (empty input or `{}`, every 1.6.0 caller) = the
/// first `ORDERS_PAGE_MAX`; `from` = the smallest id returned; `limit` 1..=`ORDERS_PAGE_MAX`, anything else
/// refused (`E_BAD_PAGE`), never clamped. An order removed between two pages shifts no other out of the walk.
#[test]
fn c70_29_get_orders_pages_by_id_cursor() {
    let mut c = account();
    let far = T0 + 365 * DAY;
    applied_limit(L_MAX_OPEN_ORDERS, 1_024);
    for n in 1..=300u64 {
        assert_eq!(try_exp(&mut c, far, T0 + DAY * (1 + n / 128)), "ok", "order {n}");
    }
    fn page(c: &TradingAccount, input: &str) -> String {
        let mut b = VMContextBuilder::new();
        b.current_account_id(me()).block_timestamp(T0 + 4 * DAY);
        let mut v = b.build();
        v.input = input.as_bytes().to_vec().into();
        testing_env!(v);
        outcome(|| {
            let ids: Vec<String> = c.get_orders().iter().map(|o| o.id.0.to_string()).collect();
            panic!("panic_msg: \"{}\"", ids.join(","));
        })
    }
    let ids = |r: std::ops::RangeInclusive<u64>| r.map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    assert_eq!(page(&c, ""), ids(1..=256), "no input: the first page");
    assert_eq!(page(&c, "{}"), ids(1..=256), "{{}}: the first page");
    assert_eq!(page(&c, r#"{"from":"251","limit":10}"#), ids(251..=260));
    assert_eq!(page(&c, r#"{"from":"257"}"#), ids(257..=300), "the last page is short");
    assert_eq!(page(&c, r#"{"from":"301","limit":5}"#), "", "past the last id: empty");
    for bad in [r#"{"limit":0}"#, r#"{"limit":257}"#, r#"{"from":7}"#, "not json"] {
        assert_eq!(page(&c, bad), "E_BAD_PAGE", "{bad}");
    }
    // a removal between pages: the cursor walk still returns every other order exactly once
    let first = page(&c, r#"{"limit":100}"#);
    device(T0 + 4 * DAY);
    c.cancel_order(U64(50));
    c.cancel_order(U64(150));
    let rest = page(&c, r#"{"from":"101","limit":256}"#);
    let walked: Vec<u64> = format!("{first},{rest}").split(',').map(|s| s.parse().unwrap()).collect();
    let want: Vec<u64> = (1..=300).filter(|i| *i != 150).collect();
    assert_eq!(walked, want);
}

/// The one accessor every limit is read through (`Dispatch::limit`): the applied value lowered by
/// the overlay. The live limits whose checks other WPs build (WP1's two emergency levers and side
/// deposits, WP2's sweep and listing cap, WP6's allowance ceiling and gas fund, WP10's lanes, the
/// no-op pull budget) read it there; off = u32::MAX for the levers.
#[test]
fn limits_accessor_reads_applied_and_restricted_values() {
    let c = account();
    let d = c.dispatch(T0);
    let off = u32::MAX as u128;
    assert_eq!(
        (0..N_LIMITS).map(|i| d.limit(i)).collect::<Vec<_>>(),
        // slots 1 and 9: the retired max_order_ttl_days (WP6, T15 removed) and max_gas_fund (queue-contract Q9)
        vec![256, 0, 512, 64, 32, 5, off, NEAR, 4, 0, 75, 200, 2, 1000, 10]
    );
    applied_limit(L_SWEEP_BATCH, 64);
    with_records(|r| r.px.as_mut().unwrap().limits[L_ORDER_FIRES_PER_DAY] = 1_500);
    let d = c.dispatch(T0);
    assert_eq!((d.limit(L_SWEEP_BATCH), d.limit(L_ORDER_FIRES_PER_DAY)), (64, 1_500));
}

// ======================= O-08: the bounded prune (the contracts lane, 2026-10-05) =======================

/// The most expired orders one placement removes.
const K: usize = 32;

/// The device at the client's 30 TGas placement prepay (hundreds of placements a day stay under
/// the daily cap).
fn device30(now: u64) {
    cx_gas(me().as_str(), None, 0, now, 30);
}

/// Places one order expiring at `expires` (at `now`, by the device); its id.
fn place_exp(c: &mut TradingAccount, expires: u64, now: u64) -> u64 {
    device30(now);
    place_exp_here(c, expires)
}

/// `place_exp` in the context already set.
fn place_exp_here(c: &mut TradingAccount, expires: u64) -> u64 {
    c.place_order(a(MEME), a("wrap.near"), U128(1000), U128(5), "{}".into(), U64(expires), vec![a(DCL)]).0
}

fn try_exp(c: &mut TradingAccount, expires: u64, now: u64) -> String {
    outcome(|| {
        place_exp(c, expires, now);
    })
}

/// (stored, expired at `now`) orders: the index, and each indexed order's record is there.
fn stored(now: u64) -> (usize, usize) {
    let index = crate::order_index();
    assert!(
        index.iter().all(|(id, _)| crate::load_order(*id).is_some()),
        "an indexed order without its record"
    );
    (index.len(), index.iter().filter(|(_, e)| *e < now).count())
}

fn ids() -> Vec<u64> {
    crate::order_index().iter().map(|(id, _)| *id).collect()
}

/// The lane's red test 1 (unit half; the sandbox half is the 30 TGas placement): 128 expired orders,
/// one placement removes exactly 32 of them, the oldest expiry first, ties by order id. Order i
/// (id i + 1) expires at base + (127 - i) / 3: later orders expire first, three to an expiry, so the
/// 32nd falls inside a tie (ids 96, 97 and 98 share one; 96 and 97 go, 98 stays).
#[test]
fn o08_a_placement_prunes_exactly_32_oldest_expiry_first_ties_by_id() {
    let mut c = account();
    let base = T0 + DAY;
    for i in 0..128u64 {
        assert_eq!(place_exp(&mut c, base + (127 - i) / 3, T0 + 1), i + 1);
    }
    let t = base + 100;
    assert_eq!(stored(t), (128, 128));
    let id = place_exp(&mut c, t + DAY, t);
    let mut kept: Vec<u64> = (1..=95).collect();
    kept.extend([98, id]);
    assert_eq!(ids(), kept, "ids 96, 97 and 99..=128 pruned");
    assert_eq!(stored(t), (97, 96));
    assert!(
        [96u64, 97, 99, 128].iter().all(|i| crate::load_order(*i).is_none()),
        "their records go with them"
    );
}

/// The lane's red test 2: a backlog of B expired orders drains within ceil(B / 32) placements, 32
/// per placement, and never more.
#[test]
fn o08_the_backlog_drains_within_ceil_backlog_over_32_placements() {
    for backlog in [128usize, 33] {
        let mut c = account();
        for _ in 0..backlog {
            place_exp(&mut c, T0 + DAY, T0 + 1);
        }
        let t = T0 + 2 * DAY;
        let mut seen = vec![];
        for p in 1..=backlog.div_ceil(K) {
            place_exp(&mut c, t + DAY, t);
            seen.push(stored(t));
            let left = backlog.saturating_sub(p * K);
            assert_eq!(stored(t), (left + p, left), "backlog {backlog}, placement {p}: {seen:?}");
        }
        assert_eq!(stored(t).1, 0, "backlog {backlog} drained in {} placements", backlog.div_ceil(K));
    }
}

/// The lane's red test 3: only live orders count against `max_open_orders`. 100 of 128 orders
/// expire and a restriction lowers the limit to its 64 floor: a placement prunes 32 (96 stored,
/// 68 of them expired) and is admitted on its 28 live; placements go on until 64 are live.
#[test]
fn o08_an_expired_order_never_counts_against_the_limit() {
    let mut c = account();
    for i in 0..128u64 {
        place_exp(&mut c, if i < 100 { T0 + DAY } else { T0 + 60 * DAY }, T0 + 1);
    }
    with_records(|r| r.px.get_or_insert_with(|| Px::empty(0)).limits[L_MAX_OPEN_ORDERS] = 64);
    let t = T0 + 2 * DAY;
    for n in 29..=64 {
        assert_eq!(try_exp(&mut c, t + DAY, t), "ok", "live order {n}");
        if n == 29 {
            assert_eq!(stored(t), (97, 68), "admitted on 28 live while 96 were stored");
        }
    }
    assert_eq!(stored(t), (64, 0));
    assert_eq!(try_exp(&mut c, t + DAY, t), "E_ORDER_LIMIT", "64 live: the limit");
}

/// The bound (the lane's condition 3): at the 256 ceiling, across placements, expiries and
/// cancels, stored (live + expired) orders never exceed `max_open_orders` + 32. Proof (in the
/// commit): only `place_order` adds an order, after pruning min(E, 32) of the E expired and
/// admitting on live < limit. With E <= 32 the result is live + 1 <= limit; with E > 32 it is
/// stored - 31 < stored. So stored never rises above max(stored before, limit) <= 256 (the
/// ceiling; 1.6.0 left at most 64), inside the lane's 256 + 32. Checked here on a deterministic
/// walk that starts from the worst state the code reaches, 256 orders all expired.
#[test]
fn o08_stored_orders_stay_within_the_limit_plus_32() {
    let mut c = account();
    applied_limit(L_MAX_OPEN_ORDERS, 256);
    let mut now = T0 + 1;
    for _ in 0..256 {
        place_exp(&mut c, now + DAY, now);
    }
    now += 2 * DAY;
    let (mut max_stored, mut seed) = (0usize, 0x5eed_u64);
    for step in 0..1_500 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let r = seed >> 33;
        match r % 10 {
            0..=5 => {
                let life = [60, 3_600, DAY / NS_PER_SEC, 30 * DAY / NS_PER_SEC][(r / 10 % 4) as usize];
                // at the 1.7.0 clients' place_order prepay (50 TGas since W7b, X70-38; CTO ruling 8 Nov): the mocked VM
                // charges a prune of 32 past the old 30 (each pruned order's builder record is removed by key); on chain
                // it burns 29.01 at 1,023 live worst-case orders (contracts/tests/tests/v170_config.rs
                // `c70_29_order_walks_at_1024`)
                cx_gas(me().as_str(), None, 0, now, 50);
                let o = outcome(|| {
                    place_exp_here(&mut c, now + life * NS_PER_SEC);
                });
                assert!(o == "ok" || o == "E_ORDER_LIMIT", "step {step}: {o}");
            }
            6 | 7 => now += (r / 10 % 7_200) * NS_PER_SEC,
            _ => {
                let all = ids();
                if !all.is_empty() {
                    device30(now);
                    c.cancel_order(U64(all[(r / 10) as usize % all.len()]));
                }
            }
        }
        let (s, e) = stored(now);
        assert!(s - e <= 256, "step {step}: {} live", s - e);
        assert!(s <= 256 + K, "step {step}: {s} stored");
        max_stored = max_stored.max(s);
    }
    assert!(max_stored <= 256, "the proof's tighter bound: {max_stored}");
}

/// Condition 5: no other semantic change. An expired order the prune left still can't fire
/// (E_EXPIRED), and a fire prunes nothing. A cancel prunes nothing either (as 1.6.0; the lane,
/// 2026-10-05: a cancel pruning 32 at 288 stored burnt 13.44 of its 20 TGas), and an expired order
/// can still be cancelled directly.
#[test]
fn o08_fire_and_cancel_prune_nothing_and_an_expired_order_cannot_fire() {
    let mut c = account();
    for _ in 0..40 {
        place_exp(&mut c, T0 + DAY, T0 + 1);
    }
    let t = T0 + 2 * DAY;
    let live = place_exp(&mut c, t + DAY, t);
    assert_eq!(stored(t), (9, 8), "ids 1..=32 pruned, 33..=40 left");
    assert_eq!(fire(&mut c, 33, sell_via(DCL), true, t), "E_EXPIRED");
    assert_eq!(fire(&mut c, live, sell_via(DCL), true, t), "ok");
    assert_eq!(stored(t), (9, 8), "a fire prunes nothing");
    let mut c = account();
    for _ in 0..40 {
        place_exp(&mut c, T0 + DAY, T0 + 1);
    }
    let live = place_exp(&mut c, T0 + 3 * DAY, T0 + 1);
    device30(t);
    c.cancel_order(U64(live));
    assert_eq!(stored(t), (40, 40), "a cancel removes its order only");
    device30(t);
    c.cancel_order(U64(40));
    assert_eq!(ids(), (1..=39).collect::<Vec<_>>(), "an expired order can be cancelled directly");
}

// ======================= item 3: features =======================

fn feature_off(bit: u8) {
    with_records(|r| r.px.get_or_insert_with(|| Px::empty(0)).features_off |= 1 << bit);
}

fn place_buy_order(c: &mut TradingAccount, now: u64) -> u64 {
    device(now);
    c.place_order(
        a("wrap.near"),
        a(MEME),
        U128(NEAR / 10),
        U128(5),
        r#"{"kind":"limit"}"#.into(),
        U64(T0 + 30 * DAY),
        vec![a(RHEA)],
    )
    .0
}

fn buy_ops() -> Vec<Op> {
    vec![
        Op::NearDeposit { amount: U128(NEAR / 10) },
        Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a(RHEA),
            amount: U128(NEAR / 10),
            msg: rhea_msg("wrap.near", MEME, 5),
            gas: U64(150 * TGAS),
        },
    ]
}

/// Plan §3.5 `features` RELAYER_BUYS (fifth pass m6): off refuses every relayer fire with a
/// non-NEAR output (a buy); a relayer sell, and the device's own fire of the buy, still run; the
/// owner's override answers it (§7.1 F6, C5).
#[test]
fn features_relayer_buys_off_refuses_relayer_buy_fires_only() {
    let mut c = account();
    let buys: Vec<u64> = (0..3).map(|i| place_buy_order(&mut c, T0 + 1 + i)).collect();
    let sell = place(&mut c, &[DCL], T0 + 4);
    feature_off(F_RELAYER_BUYS);
    assert_eq!(fire(&mut c, buys[0], buy_ops(), true, T0 + 5), "E_FEATURE_OFF:RELAYER_BUYS");
    assert_eq!(fire(&mut c, sell, sell_via(DCL), true, T0 + 6), "ok", "a relayer sell");
    assert_eq!(fire(&mut c, buys[1], buy_ops(), false, T0 + 7), "ok", "the device fires the buy");
    owner(T0 + 8);
    c.owner_feature_override(F_RELAYER_BUYS, OverrideState::Enabled, Some(U64(0)));
    assert_eq!(fire(&mut c, buys[2], buy_ops(), true, T0 + 9), "ok", "the owner's allow");
}

/// K2 / C10: a bit this wasm doesn't know, published off, changes nothing (no code path reads it).
#[test]
fn features_unknown_bits_are_ignored() {
    let mut c = account();
    sync_at(
        &mut c,
        &cfg(
            1,
            json!({"features": {"off": [9, 31]}}),
            json!([{"at": "1", "features": {"bit": 20, "on": false}}]),
        ),
        0,
        T0 + 1,
    );
    let id = place_buy_order(&mut c, T0 + 2);
    assert_eq!(fire(&mut c, id, buy_ops(), true, T0 + 3), "ok");
    assert_eq!(c.get_platform_state().features_on.len(), FEATURES.len());
}

// ======================= item 4: taxed templates =======================

/// A relayer buy order of `token` through Rhea, and its fire's ops.
fn place_buy_of(c: &mut TradingAccount, token: &str, now: u64) -> u64 {
    device(now);
    c.place_order(
        a("wrap.near"),
        a(token),
        U128(NEAR / 10),
        U128(100),
        "{}".into(),
        U64(T0 + 30 * DAY),
        vec![a(RHEA)],
    )
    .0
}

fn buy_ops_of(token: &str) -> Vec<Op> {
    vec![
        Op::NearDeposit { amount: U128(NEAR / 10) },
        Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a(RHEA),
            amount: U128(NEAR / 10),
            msg: rhea_msg("wrap.near", token, 200),
            gas: U64(150 * TGAS),
        },
    ]
}

/// The tax view the fire scheduled on `token`: (method, TGas), if any.
fn tax_view_of(token: &str) -> Option<(String, u64)> {
    get_created_receipts().into_iter().filter(|r| r.receiver_id.as_str() == token).find_map(|r| {
        r.actions.iter().find_map(|x| match x {
            near_sdk::mock::MockAction::FunctionCallWeight { method_name, prepaid_gas, .. } => {
                let m = String::from_utf8(method_name.clone()).unwrap_or_default();
                ["get_tax", "tax_info", "tax_state"]
                    .contains(&m.as_str())
                    .then(|| (m, prepaid_gas.as_gas() / TGAS))
            }
            _ => None,
        })
    })
}

fn add_taxed(suffix: &str, kind: u8, gas: u8) {
    with_records(|r| {
        r.px.get_or_insert_with(|| Px::empty(0)).add_taxed(suffix, kind, gas);
    });
}

/// L5 at dispatch: a taxed template a restriction added gates relayer buys of its tokens (any
/// depth, as the compiled list), with its own view gas; the gas budget covers it.
#[test]
fn taxed_added_template_gates_relayer_buys() {
    let mut c = account();
    let id = place_buy_of(&mut c, "x.newpad.near", T0 + 1);
    add_taxed("newpad.near", tax_kind_code(crate::venues::tax::TaxKind::NearPaid), 9);
    assert_eq!(fire(&mut c, id, buy_ops_of("x.newpad.near"), true, T0 + 2), "ok");
    assert_eq!(tax_view_of("x.newpad.near"), Some(("tax_info".into(), 9)));
}

/// L6 at dispatch: a compiled template the applied list removed (a widening that applied) no
/// longer gates; the compiled ones still do, at today's 5 TGas.
#[test]
fn taxed_removed_template_no_longer_gates() {
    let mut c = account();
    let a1 = place_buy_of(&mut c, "pkat.nearpaid.near", T0 + 1);
    let a2 = place_buy_of(&mut c, "ribbit.nearlytrade.near", T0 + 2);
    with_records(|r| {
        let k = ItemKey::new(S_TAXED, tax_kind_code(crate::venues::tax::TaxKind::NearPaid), "nearpaid.near");
        r.pc.as_mut().unwrap().atoms.push((k, Val::Taxed(None)));
    });
    assert_eq!(fire(&mut c, a1, buy_ops_of("pkat.nearpaid.near"), true, T0 + 3), "ok");
    assert_eq!(tax_view_of("pkat.nearpaid.near"), None, "removed: not gated");
    assert_eq!(fire(&mut c, a2, buy_ops_of("ribbit.nearlytrade.near"), true, T0 + 4), "ok");
    assert_eq!(tax_view_of("ribbit.nearlytrade.near"), Some(("get_tax".into(), 5)));
}

/// R8 (`taxed_overlay_view_gas_is_max`) at dispatch: where an added template overlaps an applied
/// one, the gate's view runs at the higher view gas (lowering it would fail open, second-pass M-E).
#[test]
fn taxed_view_gas_is_the_max_where_they_overlap() {
    let mut c = account();
    let id = place_buy_of(&mut c, "ribbit.nearlytrade.near", T0 + 1);
    add_taxed("nearlytrade.near", tax_kind_code(crate::venues::tax::TaxKind::Nearly), 12);
    assert_eq!(fire(&mut c, id, buy_ops_of("ribbit.nearlytrade.near"), true, T0 + 2), "ok");
    assert_eq!(tax_view_of("ribbit.nearlytrade.near"), Some(("get_tax".into(), 12)));
}

/// Checklist rule 15: a token under templates of two view kinds needs both checks (the stricter
/// wins); the gate reads one view, so until its callback reads both (5e) such a relayer buy fails
/// closed with a named refusal (a device buy carries its own tax check, DR-1).
#[test]
fn taxed_two_kinds_for_one_token_fail_closed() {
    let mut c = account();
    let id = place_buy_of(&mut c, "ribbit.nearlytrade.near", T0 + 1);
    add_taxed("nearlytrade.near", tax_kind_code(crate::venues::tax::TaxKind::NearPaid), 5);
    assert_eq!(
        fire(&mut c, id, buy_ops_of("ribbit.nearlytrade.near"), true, T0 + 2),
        "E_TAX_AMBIGUOUS:ribbit.nearlytrade.near"
    );
}

// ======================= item 5: 1Click keys and bounds, home chains =======================

/// An account whose owner set no 1Click config, with an active SOL destination (id 0).
fn oneclick_account() -> TradingAccount {
    let mut c = new_account();
    allocated();
    owner(T0);
    let dest = c.owner_add_withdraw_destination(
        "sol".into(),
        super::intents::SOL.into(),
        super::intents::SOL_RCPT.into(),
        "DESTINATION_CHAIN".into(),
    );
    assert_eq!(dest, 0);
    c
}

/// `pc`'s fixed `oneclick` slot as an applied (accepted) publication or a restriction leaves it.
fn oneclick_slot(keys: &[String], slippage: u16) {
    with_records(|r| {
        let s = &mut r.pc.as_mut().unwrap().oneclick;
        let keys: Vec<(u8, [u8; 32])> =
            keys.iter().enumerate().map(|(i, k)| (i as u8 + 1, ed25519_bytes(k).unwrap())).collect();
        s.set_keys(&keys);
        s.max_slippage_bps = slippage;
    });
}

fn withdraw(c: &mut TradingAccount, id: &str, slippage: Option<u64>, now: u64) -> String {
    withdraw_usd(c, id, slippage, None, now)
}

/// `withdraw` with the quote's signed USD amounts `(in, out)` (the loss bound reads them).
fn withdraw_usd(
    c: &mut TradingAccount,
    id: &str,
    slippage: Option<u64>,
    usd: Option<(&str, &str)>,
    now: u64,
) -> String {
    // a deposit address per withdraw (an address is used once, E_QUOTE_REPLAY)
    let addr: String = env::sha256_array(id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let q = super::intents::signed(NEAR, now, |m| {
        m["depositAddress"] = addr.clone().into();
        if let Some(s) = slippage {
            m["slippageTolerance"] = s.into();
        }
        if let Some((i, o)) = usd {
            m["amountInUsd"] = i.into();
            m["amountOutUsd"] = o.into();
        }
    });
    super::intents::device_ctx(now);
    outcome(|| super::intents::wcc(c, id, 0, "wrap.near", NEAR, &q))
}

/// Plan §3.3 step 3, §3.5 `oneclick`; the 5c duty: with no owner config (`1c`) the 1Click path
/// checks `pc`'s slot (an accepted rotation, a key restriction); the owner's own config wins
/// where set; after `owner_clear_oneclick_config` the slot applies again.
#[test]
fn oneclick_reads_pcs_slot_unless_the_owner_set_one() {
    let mut c = oneclick_account();
    let test_key = super::intents::pk_str(&super::intents::test_sk());
    let at = super::intents::ACTIVE;
    oneclick_slot(std::slice::from_ref(&test_key), 150);
    assert_eq!(withdraw(&mut c, "w1", None, at), "ok", "the slot's key");
    owner(at + 1);
    c.owner_set_oneclick_config(vec![crate::intents::ONECLICK_MANAGER_KEY.into()], 300, None, None);
    assert_eq!(withdraw(&mut c, "w2", None, at + 2), "E_QUOTE_SIG", "the owner's own config wins");
    owner(at + 3);
    c.owner_clear_oneclick_config();
    assert_eq!(withdraw(&mut c, "w3", None, at + 4), "ok", "cleared: the slot again");
    assert_eq!(c.get_effective_oneclick_config().config.keys, vec![test_key]);
    // every key restricted away: fails closed (F8f)
    oneclick_slot(&[], 150);
    assert_eq!(withdraw(&mut c, "w4", None, at + 5), "E_QUOTE_SIG");
}

/// Q20 (plan §2 Q20, R12; §3.5 defaults): the platform slot's compiled LOSS bound for a cross-chain
/// withdraw is 150 bps (1.6.1: 50); its slippage bound stays 1.6.1's 100 bps. A lower bound (a
/// restriction) binds.
#[test]
fn oneclick_q20_loss_bound_is_150_and_slippage_stays_100() {
    let mut c = oneclick_account();
    let test_key = super::intents::pk_str(&super::intents::test_sk());
    let at = super::intents::ACTIVE;
    // an accepted rotation to the test key: the slot's bounds stay its compiled defaults
    with_records(|r| {
        let key = ed25519_bytes(&test_key).unwrap();
        r.pc.as_mut().unwrap().oneclick.set_keys(&[(1, key)]);
    });
    let cfg = c.get_effective_oneclick_config().config;
    assert_eq!((cfg.max_slippage_bps, cfg.max_loss_bps), (100, 150));
    assert_eq!(withdraw_usd(&mut c, "l1", None, Some(("100", "98.8")), at), "ok", "a 120 bps loss");
    assert_eq!(withdraw_usd(&mut c, "l2", None, Some(("100", "98.4")), at + 1), "E_QUOTE_LOSS", "160 bps");
    assert_eq!(withdraw(&mut c, "s1", Some(100), at + 2), "ok");
    assert_eq!(withdraw(&mut c, "s2", Some(120), at + 3), "E_QUOTE_MISMATCH", "slippage stays at 100");
    with_records(|r| r.pc.as_mut().unwrap().oneclick.max_loss_bps = 60);
    assert_eq!(
        withdraw_usd(&mut c, "l3", None, Some(("100", "98.8")), at + 4),
        "E_QUOTE_LOSS",
        "a lowered bound"
    );
}

/// Plan §3.5 `home` (X-14): a signer-kind owner's derived EVM home is accepted only on the
/// effective home chains, in the asset forms compiled in owner.rs (omft/omdep, HOT, 1cs).
#[test]
fn home_assets_follow_the_effective_home_chains() {
    use crate::owner::is_evm_home_asset_in as home;
    let all: Vec<String> = COMPILED_HOME.iter().map(|c| c.to_string()).collect();
    let without = |c: &str| all.iter().filter(|x| *x != c).cloned().collect::<Vec<_>>();
    let base = "nep141:base-0x833589fcd6edb6e08f4c7c32d4f71b54bda02913.omft.near";
    let bsc_hot = "nep245:v2_1.omni.hot.tg:56_11111111111111111111";
    let arb_1cs = "1cs_v1:arb:erc20:0xaf88d065e77c8cc2239327c5edb3a432268e5831";
    for a in [base, bsc_hot, arb_1cs] {
        assert!(home(a, &all), "{a}");
        assert_eq!(home(a, &all), crate::owner::is_evm_home_asset(a), "the compiled set = 1.6.0");
    }
    assert!(!home(base, &without("base")));
    assert!(!home(bsc_hot, &without("bsc")));
    assert!(!home(arb_1cs, &without("arb")));
    assert!(home(base, &without("arb")));
    // a chain the code has no form for is never accepted, whatever the list says
    assert!(!home("nep141:zksync-0x833589fcd6edb6e08f4c7c32d4f71b54bda02913.omft.near", &["zksync".into()]));
}

/// A `pc` this code can't read (a later layout after a downgrade) fails the 1Click path and the
/// home check closed, never with a panic (the funding re-check in `on_chain_mid` reads the same
/// config and must hold the route cleanly, not fail its callback).
#[test]
fn unreadable_pc_fails_oneclick_and_home_closed_without_panic() {
    let _c = oneclick_account();
    sync_ctx_big();
    env::storage_write(K_PC, &[9, 9, 9]);
    assert!(crate::platform::oneclick_slot().entries().is_empty());
    assert!(crate::platform::home_chains().is_empty());
    assert!(crate::intents::effective_oneclick().keys.is_empty());
}

fn sync_ctx_big() {
    cx(me().as_str(), None, 0, T0);
}

// ======================= item 6: the fee =======================

/// The maximum fee the last `execute` event reserved.
fn reserved_fee() -> u128 {
    let e = get_logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .rfind(|v| v["event"] == "execute")
        .expect("an execute event");
    e["data"]["fee"].as_str().unwrap().parse().unwrap()
}

fn device_buy(c: &mut TradingAccount, amount: u128, now: u64) -> String {
    let ops = vec![
        Op::NearDeposit { amount: U128(amount) },
        Op::FtTransferCall {
            token: a("wrap.near"),
            receiver_id: a(RHEA),
            amount: U128(amount),
            msg: rhea_msg("wrap.near", MEME, 5),
            gas: U64(150 * TGAS),
        },
    ];
    trade(c, ops, now)
}

/// Plan §3.5 `fee`, R4, P1, P5: a dispatch reserves the effective fee: the applied fee (a fee
/// restriction writes the lowered fee into `pc`) lowered by every live fee record until its
/// `until_ns`. The default is the creation fee (1.6.0).
#[test]
fn fee_dispatch_reserves_the_effective_fee() {
    let mut c = account();
    let amount = NEAR / 10;
    assert_eq!(device_buy(&mut c, amount, T0 + 1), "ok");
    assert_eq!(reserved_fee(), amount / 100, "the creation fee, 100 bps");
    with_records(|r| r.pc.as_mut().unwrap().fee_bps = 50);
    assert_eq!(device_buy(&mut c, amount, T0 + 2), "ok");
    assert_eq!(reserved_fee(), amount / 200, "a fee restriction: 50 bps");
    with_records(|r| r.po.get_or_insert_with(Po::default).fee.live = vec![(20, T0 + DAY)]);
    assert_eq!(device_buy(&mut c, amount, T0 + 3), "ok");
    assert_eq!(reserved_fee(), amount * 20 / 10_000, "a live fee record: 20 bps");
    assert_eq!(device_buy(&mut c, amount, T0 + DAY + 1), "ok");
    assert_eq!(reserved_fee(), amount / 200, "the record expired");
}

// ======================= item 7: the relayer key set, rl, co-signing =======================

/// The automation key as an applied platform `relayer` addition at slot `slot` (the factory's
/// append-only index).
fn list_relayer(pk: &PublicKey, slot: u8) {
    with_records(|r| {
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, &String::from(pk)), Val::Key(Some(slot))));
        pc.mark_relayer_was(slot);
    });
}

fn unlist_relayer(pk: &PublicKey) {
    with_records(|r| {
        let key = String::from(pk);
        r.pc.as_mut().unwrap().atoms.retain(|(k, _)| !(k.section == S_RELAYER && k.key == key));
    });
}

/// A new account whose automation key is a listed platform key (slot 40) installed after listing.
fn platform_key_account() -> TradingAccount {
    let mut c = new_account();
    allocated();
    list_relayer(&auto_pk(), 40);
    owner(T0);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    c
}

/// A token -> token order (C70-57): 1000 MEME for at least 5 `out` on `dex`, and its fire's one swap.
fn t2t(c: &mut TradingAccount, out: &str, dex: &str, now: u64) -> (u64, Vec<Op>) {
    device(now);
    let id =
        c.place_order(a(MEME), a(out), U128(1000), U128(5), "{}".into(), U64(T0 + 30 * DAY), vec![a(dex)]).0;
    let msg = if dex == DCL {
        json!({"Swap": {"pool_ids": [format!("{MEME}|{out}|2000")], "output_token": out, "min_output_amount": "5"}})
            .to_string()
    } else {
        rhea_msg(MEME, out, 5)
    };
    let op = Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(dex),
        amount: U128(1000),
        msg,
        gas: U64(100 * TGAS),
    };
    (id, vec![op])
}

/// C70-57 under the platform's rows: a relayer's token -> token fire is refused on a venue whose `relayer` flag is off
/// (a device fire still runs), a venue off for all refuses a device fire too (`enabled`), and a key the platform refuses
/// fires nothing (the device still fires); a taxed output gates it on the token's view (the same gate as a buy's), and a token under two kinds of
/// template fails closed. Red on bd70765ce: each relayer fire is E_RELAYER_SELL_ONLY.
#[test]
fn c70_57_token_to_token_under_the_platform_rows() {
    let usdc = "usdc.near";
    let mut c = account();
    let (id, ops) = t2t(&mut c, usdc, DCL, T0 + 1);
    let (id2, ops2) = t2t(&mut c, usdc, DCL, T0 + 2);
    let (id3, ops3) = t2t(&mut c, usdc, DCL, T0 + 3);
    restrict(1, VF_RELAYER);
    assert_eq!(fire(&mut c, id, ops.clone(), true, T0 + 5), off(DCL, "relayer"));
    assert_eq!(fire(&mut c, id2, ops2, false, T0 + 6), "ok", "a device fire");
    restrict(1, VF_ENABLED);
    assert_eq!(fire(&mut c, id3, ops3, false, T0 + 7), off(DCL, "enabled"));
    // a taxed output
    let mut c = account();
    let (id, ops) = t2t(&mut c, "x.newpad.near", RHEA, T0 + 1);
    add_taxed("newpad.near", tax_kind_code(crate::venues::tax::TaxKind::NearPaid), 9);
    assert_eq!(fire(&mut c, id, ops, true, T0 + 2), "ok");
    assert_eq!(tax_view_of("x.newpad.near"), Some(("tax_info".into(), 9)), "gated as a buy");
    let mut c = account();
    let (id, ops) = t2t(&mut c, "ribbit.nearlytrade.near", RHEA, T0 + 1);
    add_taxed("nearlytrade.near", tax_kind_code(crate::venues::tax::TaxKind::NearPaid), 5);
    assert_eq!(fire(&mut c, id, ops, true, T0 + 2), "E_TAX_AMBIGUOUS:ribbit.nearlytrade.near");
    // a key the platform refuses
    let mut c = platform_key_account();
    let (id, ops) = t2t(&mut c, usdc, RHEA, T0 + 1);
    let (id2, ops2) = t2t(&mut c, usdc, RHEA, T0 + 2);
    with_records(|r| r.px.as_mut().unwrap().refuse_key(40));
    assert_eq!(fire(&mut c, id, ops, true, T0 + 5), "E_KEY_REFUSED");
    assert_eq!(fire(&mut c, id2, ops2, false, T0 + 6), "ok", "the device still fires");
}

/// Plan §3.5 `relayer` (R3): a platform refusal of a key is contract-side only: that key's fires
/// are refused (`E_KEY_REFUSED`), nothing deleted; the owner's override answers it for this
/// account; a lift lets the same key fire again.
#[test]
fn relayer_refused_platform_key_cannot_fire() {
    let mut c = platform_key_account();
    let ids: Vec<u64> = (0..3).map(|i| place(&mut c, &[DCL], T0 + 1 + i)).collect();
    with_records(|r| r.px.as_mut().unwrap().refuse_key(40));
    assert_eq!(fire(&mut c, ids[0], sell_via(DCL), true, T0 + 5), "E_KEY_REFUSED");
    assert_eq!(fire(&mut c, ids[1], sell_via(DCL), false, T0 + 6), "ok", "the device still fires");
    owner(T0 + 7);
    c.owner_relayer_override(auto_pk(), true, Some(U64(0)));
    assert_eq!(fire(&mut c, ids[2], sell_via(DCL), true, T0 + 8), "ok", "the owner's allow");
}

/// The 5c duty: `rl` keeps the slot an installed platform key had, so after the platform removes
/// the addition (the key known only by its published index), a refusal by that index still stops
/// it, and the owner's relayer override still resolves it (5c: E_UNKNOWN_KEY).
#[test]
fn rl_keeps_an_installed_keys_slot_after_its_addition_is_removed() {
    let mut c = platform_key_account();
    let ids: Vec<u64> = (0..2).map(|i| place(&mut c, &[DCL], T0 + 1 + i)).collect();
    unlist_relayer(&auto_pk());
    with_records(|r| r.px.as_mut().unwrap().refuse_key(40));
    assert_eq!(fire(&mut c, ids[0], sell_via(DCL), true, T0 + 5), "E_KEY_REFUSED", "refused by slot");
    owner(T0 + 6);
    assert_eq!(outcome(|| c.owner_relayer_override(auto_pk(), true, Some(U64(0)))), "ok");
    assert_eq!(fire(&mut c, ids[1], sell_via(DCL), true, T0 + 7), "ok");
    let d = c.dispatch(T0 + 8);
    assert!(d.was_listed(&auto_pk()), "RotateAutomation's 'from was listed' (WP6), by slot");
}

/// A key the owner chose outside the platform list has no slot: no platform refusal reaches it
/// (the owner's choice, as 1.6.0). `rl` holds its entry with no slot (review M1: fixed width, so
/// a later sync that names the key fills it in place).
#[test]
fn owner_chosen_key_has_no_slot() {
    use crate::platform::roles::{load_rl, NO_SLOT, ROLE_RELAYER_ID};
    let mut c = account();
    let id = place(&mut c, &[DCL], T0 + 1);
    with_records(|r| r.px.as_mut().unwrap().refuse_key(40));
    assert_eq!(fire(&mut c, id, sell_via(DCL), true, T0 + 2), "ok");
    let rl = load_rl();
    let e =
        rl.roles.iter().find(|r| r.role == ROLE_RELAYER_ID).unwrap().keys.iter().find(|k| k.key == auto_pk());
    assert_eq!(e.map(|k| k.slot), Some(NO_SLOT));
    assert_eq!(rl.slot(ROLE_RELAYER_ID, &auto_pk()), None);
    assert!(!c.dispatch(T0 + 3).was_listed(&auto_pk()));
}

/// The accessors WP1 and WP6 read: the effective relayer key set (compiled + applied additions,
/// minus refusals, the owner's override winning) and the effective co-signing policy (the platform's
/// switch, off by default, C70-26; the relayer role's keys, k and max_age with the overlay applied).
#[test]
fn relayer_set_and_cosign_policy_accessors() {
    let c = platform_key_account();
    let k = String::from(&auto_pk());
    assert_eq!(c.dispatch(T0).relayer_set(), vec![(40, k.clone())]);
    with_records(|r| r.px.as_mut().unwrap().refuse_key(40));
    assert!(c.dispatch(T0).relayer_set().is_empty());
    let p = c.dispatch(T0).cosign_policy();
    assert!(!p.on && p.keys.is_empty() && p.k == COSIGN_K_DEFAULT && p.max_age == COSIGN_MAX_AGE_DEFAULT);
    with_records(|r| {
        r.px.as_mut().unwrap().cosign_k_min = 2;
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        pc.atoms.push((ItemKey::new(S_COSIGN, COSIGN_ON, ""), Val::Flag(true)));
    });
    let p = c.dispatch(T0).cosign_policy();
    assert!(p.on && p.k == 2);
}

/// `rl` stays bounded by the relayer role set: an install keeps only the entries of keys still in
/// the set (current, pending, retired-until-deleted; MAX_RELAYER_KEYS) plus the new key.
#[test]
fn rl_is_bounded_by_the_role_set() {
    use crate::platform::roles::{load_rl, remember_install, ROLE_RELAYER_ID};
    let _c = account();
    let keys: Vec<PublicKey> = (1..=12u8)
        .map(|i| format!("ed25519:{}", near_sdk::bs58::encode([i; 32]).into_string()).parse().unwrap())
        .collect();
    for (i, k) in keys.iter().enumerate() {
        list_relayer(k, 40 + i as u8);
    }
    cx(me().as_str(), None, 0, T0);
    for (i, k) in keys.iter().enumerate() {
        // the role set holds this key and the one before it (a rotation in flight)
        let members: Vec<PublicKey> = keys[i.saturating_sub(1)..=i].to_vec();
        remember_install(k, &members);
        let rl = load_rl();
        let n = rl.roles.iter().find(|r| r.role == ROLE_RELAYER_ID).map_or(0, |r| r.keys.len());
        assert!(n <= 2, "{n} entries after install {i}");
        assert_eq!(rl.slot(ROLE_RELAYER_ID, k), Some(40 + i as u8));
    }
}

const H: u64 = 3_600 * NS_PER_SEC;

/// Review M1 (5d): one case of a platform refusal of a relayer key this account installed before
/// the key's addition applied. The addition (key, idx 40) is published, then the owner installs
/// the key: pending on a follow-on account, only "available" (stored nowhere) on a follow-off one.
/// The key leaks and the platform refuses it by key and index, its addition still published or
/// dropped by then, in a sync with no deposit (the fixed allocation only).
fn m1_case(follow: bool, dropped: bool) -> Vec<(&'static str, String, String)> {
    let mut got: Vec<(&'static str, String, String)> = vec![];
    let mut c = new_account();
    allocated();
    if !follow {
        owner(T0);
        c.owner_set_follow(false);
    }
    let k = String::from(&auto_pk());
    let listed = json!({"relayer": {"keys": [{"idx": 40, "key": k}]}});
    sync_at(&mut c, &cfg(1, listed.clone(), json!([])), NEAR, T0);
    owner(T0 + 1);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    // at the install: a pending addition's slot is known; an available one is stored nowhere, so
    // the key is learned at the next sync that names it
    owner(T0 + 2);
    let want = if follow { "ok" } else { "E_UNKNOWN_KEY" };
    got.push((
        "override before a sync",
        outcome(|| c.owner_relayer_override(auto_pk(), false, None)),
        want.into(),
    ));
    let ids: Vec<u64> = (0..2).map(|i| place(&mut c, &[DCL], T0 + 3 + i)).collect();
    let rl_len = env::storage_read(b"rl").map(|b| b.len());
    got.push(("rl entry written at the install", rl_len.is_some().to_string(), "true".into()));
    let sections = if dropped { json!({}) } else { listed };
    let refusal = json!([{"at": "2", "relayer": {"key": k, "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(2, sections, refusal), 0, T0 + H);
    got.push(("slot 40 refused", eff().key_refused(40).to_string(), "true".into()));
    let rl_now = env::storage_read(b"rl").map(|b| b.len());
    got.push(("rl written in place", format!("{rl_now:?}"), format!("{rl_len:?}")));
    got.push(("relayer fire", fire(&mut c, ids[0], sell_via(DCL), true, T0 + H + 1), "E_KEY_REFUSED".into()));
    owner(T0 + H + 2);
    let allow = outcome(|| c.owner_relayer_override(auto_pk(), true, Some(U64(u64::MAX))));
    got.push(("override after the refusal", allow, "ok".into()));
    got.push((
        "fire after the owner's allow",
        fire(&mut c, ids[1], sell_via(DCL), true, T0 + H + 3),
        "ok".into(),
    ));
    got
}

/// Review M1 (5d; the 5c hand-off "a key known only by a published index waits for 5d's rl
/// slot"): a platform refusal reaches a relayer key installed before its addition applied, with
/// the addition still published (follow on: pending), dropped, or on a follow-off account (only
/// available). `rl` holds a fixed-width entry for every installed relayer key (no slot = 0xFF):
/// the install takes the slot from a pending item too, and a sync that names the key (its
/// published addition, or the refusal) writes the slot in place.
#[test]
fn m1_refusal_reaches_a_key_installed_before_its_addition_applied() {
    let (mut got, mut want) = (vec![], vec![]);
    for (follow, dropped) in [(true, false), (true, true), (false, false), (false, true)] {
        for (step, g, w) in m1_case(follow, dropped) {
            let case = format!("follow {follow}, dropped {dropped}: {step}");
            got.push((case.clone(), g));
            want.push((case, w));
        }
    }
    assert_eq!(got, want);
}

/// Review M1, the sync side of the same rule (m8 b: the account's own slot for a key wins): a
/// refusal that names an installed key with another index (its addition dropped) refuses the slot
/// `rl` holds for the key, the one every dispatch reads, never the published index.
#[test]
fn m1_the_accounts_own_slot_wins_over_a_refusals_index() {
    let mut c = new_account();
    allocated();
    let k = String::from(&auto_pk());
    sync_at(&mut c, &cfg(1, json!({"relayer": {"keys": [{"idx": 40, "key": k}]}}), json!([])), NEAR, T0);
    owner(T0 + 1);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    let id = place(&mut c, &[DCL], T0 + 2);
    let refusal = json!([{"at": "2", "relayer": {"key": k, "idx": 41, "refused": true}}]);
    sync_at(&mut c, &cfg(2, json!({}), refusal), 0, T0 + H);
    let (on40, on41) = (eff().key_refused(40), eff().key_refused(41));
    let fired = fire(&mut c, id, sell_via(DCL), true, T0 + H + 1);
    assert_eq!((on40, on41, fired.as_str()), (true, false, "E_KEY_REFUSED"));
}

// ======================= 5d2: keys installed before 1.7.0, index reuse =======================

/// The relayer role's `rl` entry for `pk`: Some(slot) (NO_SLOT included) or None (no entry).
fn rl_entry(pk: &PublicKey) -> Option<u8> {
    use crate::platform::roles::{load_rl, ROLE_RELAYER_ID};
    let rl = load_rl();
    rl.roles.iter().find(|r| r.role == ROLE_RELAYER_ID)?.keys.iter().find(|k| k.key == *pk).map(|k| k.slot)
}

/// A relayer key installed by 1.6.0 code: installed, then its `rl` entry removed (1.6.0 writes
/// none).
fn install_as_160(c: &mut TradingAccount, pk: &PublicKey) {
    owner(T0);
    c.owner_set_automation_key(pk.clone(), U128(NEAR), None, None);
    automation_cb(c, pk.clone(), true);
    env::storage_remove(b"rl");
}

/// 5d2 (review Minor): one case of a refusal of a relayer key installed by 1.6.0 code. After the
/// update: `paid_alloc` = the factory's `receive_allocation` (else the allocation predates this
/// code), then the addition (key, idx 40) is published (follow on or off) and the key refused by
/// name, its addition still published or dropped. `sync_deposit` is what both syncs attach.
fn pre170_case(follow: bool, dropped: bool, paid_alloc: bool, sync_deposit: u128) -> Steps {
    let mut got: Steps = vec![];
    let mut push = |step: &str, g: String, w: &str| got.push((step.to_string(), g, w.to_string()));
    let mut c = new_account();
    install_as_160(&mut c, &auto_pk());
    if paid_alloc {
        super::v170_config::from_factory(3 * NEAR / 100, "tt.near");
        c.receive_allocation();
        push("rl entry from the allocation", format!("{:?}", rl_entry(&auto_pk())), "Some(255)");
    } else {
        allocated();
    }
    if !follow {
        owner(T0 + 1);
        c.owner_set_follow(false);
    }
    let k = String::from(&auto_pk());
    let listed = json!({"relayer": {"keys": [{"idx": 40, "key": k}]}});
    sync_at(&mut c, &cfg(1, listed.clone(), json!([])), sync_deposit, T0 + 2);
    let ids: Vec<u64> = (0..2).map(|i| place(&mut c, &[DCL], T0 + 3 + i)).collect();
    let sections = if dropped { json!({}) } else { listed };
    let refusal = json!([{"at": "2", "relayer": {"key": k, "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(2, sections, refusal), sync_deposit, T0 + H);
    push("slot 40 refused", eff().key_refused(40).to_string(), "true");
    push("rl slot", format!("{:?}", rl_entry(&auto_pk())), "Some(40)");
    push("relayer fire", fire(&mut c, ids[0], sell_via(DCL), true, T0 + H + 1), "E_KEY_REFUSED");
    owner(T0 + H + 2);
    push("override", outcome(|| c.owner_relayer_override(auto_pk(), true, Some(U64(u64::MAX)))), "ok");
    push("fire after the allow", fire(&mut c, ids[1], sell_via(DCL), true, T0 + H + 3), "ok");
    got
}

/// `(step, got, want)` of one case.
type Steps = Vec<(String, String, String)>;

fn check_cases(cases: Vec<(String, Steps)>) {
    let (mut got, mut want) = (vec![], vec![]);
    for (case, steps) in cases {
        for (step, g, w) in steps {
            got.push((format!("{case}: {step}"), g));
            want.push((format!("{case}: {step}"), w));
        }
    }
    assert_eq!(got, want);
}

/// 5d2 (review Minor): a relayer key installed by 1.6.0 code (no `rl` entry) gets its entry at
/// the update's allocation (`receive_allocation`, factory-paid), so a refusal by name reaches it
/// in all four cases (follow on / off, addition published / dropped), even with syncs that attach
/// nothing.
#[test]
fn pre170_key_gets_its_rl_entry_at_the_allocation() {
    let mut cases = vec![];
    for (follow, dropped) in [(true, false), (true, true), (false, false), (false, true)] {
        cases.push((format!("follow {follow}, dropped {dropped}"), pre170_case(follow, dropped, true, 0)));
    }
    check_cases(cases);
}

/// 5d2 (review Minor), an allocation made before this code (no entry written there): the first
/// sync whose deposit covers the bytes writes the missing entries (then fills the slot); a sync
/// that can't pay for them writes nothing (`rl` never grows unpaid).
#[test]
fn pre170_key_gets_its_rl_entry_at_a_paid_sync_never_an_unpaid_one() {
    let mut cases = vec![];
    for (follow, dropped) in [(true, false), (true, true), (false, false), (false, true)] {
        cases
            .push((format!("follow {follow}, dropped {dropped}"), pre170_case(follow, dropped, false, NEAR)));
    }
    check_cases(cases);
    let mut c = new_account();
    install_as_160(&mut c, &auto_pk());
    allocated();
    let k = String::from(&auto_pk());
    let listed = json!({"relayer": {"keys": [{"idx": 40, "key": k}]}});
    sync_at(&mut c, &cfg(1, listed, json!([])), 0, T0 + 2);
    assert_eq!(rl_entry(&auto_pk()), None, "an unpaid sync writes no entry");
}

/// 5d2 nit 1 (index reuse sees `rl` and `relayer_was`): a WP8 slot reuse, a second key published
/// at the index of a key this account installed (and applied), is refused (`index_reused`), so
/// one refusal never stops both keys and one allow never re-enables both.
#[test]
fn nit1_a_reused_relayer_slot_is_refused() {
    let mut got: Steps = vec![];
    let mut push = |step: &str, g: String, w: &str| got.push((step.to_string(), g, w.to_string()));
    let mut c = new_account();
    allocated();
    let (k1, k2pk) = (String::from(&auto_pk()), super::v170_config::key(2).parse::<PublicKey>().unwrap());
    let k2 = String::from(&k2pk);
    let s1 = json!({"relayer": {"keys": [{"idx": 40, "key": k1}]}});
    sync_at(&mut c, &cfg(1, s1.clone(), json!([])), NEAR, T0);
    sync_at(&mut c, &cfg(1, s1, json!([])), NEAR, T0 + 72 * H);
    owner(T0 + 72 * H + 1);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    // K1's addition withdrawn, then K2 published at K1's index
    sync_at(&mut c, &cfg(2, json!({"relayer": {"keys": []}}), json!([])), NEAR, T0 + 73 * H);
    let s2 = json!({"relayer": {"keys": [{"idx": 40, "key": k2}]}});
    sync_at(&mut c, &cfg(3, s2.clone(), json!([])), NEAR, T0 + 74 * H);
    let reuse = super::v170_config::refused(&synced(), &format!("relayer:{k2}"));
    push("the reuse", format!("{reuse:?}"), "Some(\"index_reused\")");
    sync_at(&mut c, &cfg(3, s2.clone(), json!([])), NEAR, T0 + 147 * H);
    // K2 installed while K1 stays a relayer (a rotation in flight: K1's deletion unconfirmed)
    owner(T0 + 147 * H + 1);
    c.owner_set_automation_key(k2pk.clone(), U128(NEAR), None, None);
    let ids: Vec<u64> = (0..3).map(|i| place(&mut c, &[DCL], T0 + 147 * H + 2 + i)).collect();
    let refusal = json!([{"at": "4", "relayer": {"key": k2, "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(4, s2, refusal), 0, T0 + 148 * H);
    // review 2 m3: this account holds K2 (installed) and can't bind its refusal: its own reason
    let r = super::v170_config::refused(&synced(), "restrict:relayer@4");
    push("the refusal of K2 (held here) at K1's slot", format!("{r:?}"), "Some(\"held_key_unbound\")");
    push("K1 fires (its own slot 40)", fire(&mut c, ids[0], sell_via(DCL), true, T0 + 148 * H + 1), "ok");
    // v1.7 (WP10): K2 fires once its AddKey has landed (an install in flight never fires)
    automation_cb(&mut c, k2pk.clone(), true);
    cx(me().as_str(), Some(k2pk.clone()), 0, T0 + 148 * H + 2);
    let k2_fire =
        outcome(|| c.execute_order(U64(ids[1]), sell_via(DCL), None, crate::tests::rev(U64(ids[1]))));
    push("K2 fires (no slot here: its addition was refused)", k2_fire, "ok");
    owner(T0 + 148 * H + 3);
    let allow = outcome(|| c.owner_relayer_override(k2pk.clone(), true, Some(U64(u64::MAX))));
    push("an allow of K2", allow, "E_UNKNOWN_KEY");
    push("slot 40 refused", eff().key_refused(40).to_string(), "false");
    check_cases(vec![("after an applied addition".into(), got), ("rl only".into(), reuse_rl_only())]);
}

/// The same reuse when only `rl` knows the slot: K1 installed while its addition (40) was pending,
/// the addition withdrawn before it applied (no `relayer_was`), K2 published at 40 and then
/// refused by name with its addition dropped.
fn reuse_rl_only() -> Steps {
    let mut got: Steps = vec![];
    let mut push = |step: &str, g: String, w: &str| got.push((step.to_string(), g, w.to_string()));
    let mut c = new_account();
    allocated();
    let (k1, k2pk) = (String::from(&auto_pk()), super::v170_config::key(2).parse::<PublicKey>().unwrap());
    let k2 = String::from(&k2pk);
    sync_at(&mut c, &cfg(1, json!({"relayer": {"keys": [{"idx": 40, "key": k1}]}}), json!([])), NEAR, T0);
    owner(T0 + 1);
    c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
    automation_cb(&mut c, auto_pk(), true);
    let s2 = json!({"relayer": {"keys": [{"idx": 40, "key": k2}]}});
    sync_at(&mut c, &cfg(2, s2, json!([])), NEAR, T0 + H);
    let reuse = super::v170_config::refused(&synced(), &format!("relayer:{k2}"));
    push("the reuse", format!("{reuse:?}"), "Some(\"index_reused\")");
    let id = place(&mut c, &[DCL], T0 + H + 1);
    let refusal = json!([{"at": "3", "relayer": {"key": k2, "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(3, json!({}), refusal), 0, T0 + 2 * H);
    let r = super::v170_config::refused(&synced(), "restrict:relayer@3");
    push("the refusal of K2 (not held here) at K1's slot", format!("{r:?}"), "Some(\"index_reused\")");
    push("K1 fires (its own slot 40)", fire(&mut c, id, sell_via(DCL), true, T0 + 2 * H + 1), "ok");
    got
}

/// C70-44 V5 (mutant M10): a relayer refusal published in another generation's index never binds the slot it
/// names in the account's. The account reads generation 1, where slot 40 is the key it installed (L, follow
/// off: the addition only available, its slot learned at this same sync); a refusal of an unknown key K at
/// generation 2's slot 40 binds no slot (`other_gen`), and L still fires.
#[test]
fn c44_relayer_refusal_other_gen_never_hits_another_key() {
    let mut c = account();
    owner(T0);
    c.owner_set_follow(false);
    let id = place(&mut c, &[DCL], T0 + 1);
    let l = String::from(&auto_pk());
    let k = super::v170_config::key(9);
    let s = json!({"relayer": {"keys": [{"idx": 40, "key": l}]}});
    let refusal = json!([{"at": "2", "relayer": {"key": k, "idx": 40, "refused": true, "gen": 2}}]);
    sync_at(&mut c, &super::v170_config::cfg_gen(2, s, refusal, 1), NEAR, T0 + 2);
    let d = synced();
    assert_eq!(super::v170_config::refused(&d, "restrict:relayer@2").as_deref(), Some("other_gen"), "{d}");
    let st = c.get_platform_state();
    assert_eq!((st.relayer_gen, rl_entry(&auto_pk())), (1, Some(40)), "generation 1; L's slot learned");
    assert!(st.restrictions.keys_refused.is_empty(), "{:?}", st.restrictions.keys_refused);
    assert_eq!(fire(&mut c, id, sell_via(DCL), true, T0 + 3), "ok", "L fires");

    // the case only the generation decides: generation 1 adopted from relayer:1, so this account has not read the
    // page that holds L at 40 and no key marks slot 40 taken here. The generation-2 refusal at 40 still binds
    // nothing, and when relayer:0 is read L takes slot 40 and fires.
    use super::v170_config::{cfg_read, sync_pages};
    let mut c = account();
    owner(T0);
    c.owner_set_follow(false);
    let id = place(&mut c, &[DCL], T0 + 1);
    let (r0, r1) = (1 << page_code("relayer:0").unwrap(), 1 << page_code("relayer:1").unwrap());
    let m = json!({"relayer": {"keys": [{"idx": 100, "key": super::v170_config::key(8)}]}});
    sync_pages(&mut c, &cfg_read(1, &m, json!([]), 1, r1), r1, NEAR, T0 + 2);
    assert_eq!(c.get_platform_state().relayer_gen, 1, "adopted from relayer:1");
    let refusal = json!([{"at": "2", "relayer": {"key": k, "idx": 40, "refused": true, "gen": 2}}]);
    let raw = json!({"seq": "2", "restrict": refusal.clone(), "pages": {}}).to_string();
    sync_pages(&mut c, raw.as_bytes(), 0, NEAR, T0 + 3);
    let d = synced();
    assert_eq!(super::v170_config::refused(&d, "restrict:relayer@2").as_deref(), Some("other_gen"), "{d}");
    let st = c.get_platform_state();
    assert!(
        st.restrictions.keys_refused.is_empty(),
        "slot 40 free here, still unbound: {:?}",
        st.restrictions.keys_refused
    );
    let s = json!({"relayer": {"keys": [{"idx": 40, "key": l}, {"idx": 100, "key": super::v170_config::key(8)}]}});
    sync_pages(&mut c, &cfg_read(3, &s, refusal, 1, r0), r0, NEAR, T0 + 4);
    assert_eq!(rl_entry(&auto_pk()), Some(40), "L's slot learned");
    assert_eq!(fire(&mut c, id, sell_via(DCL), true, T0 + 5), "ok", "L fires");
}

/// C70-77 (Q2 = B), the missing-venue guard: an overlay venue on a page the account hasn't read (an `init` read
/// cut before it) is not in the applied table, so a device trade through it, an order naming it and a stored
/// order's fire through it are refused with nothing sent. After the sync that reads the page, an order on it
/// fires through it.
#[test]
fn c77_unread_overlay_venue_is_refused_until_its_page_is_read() {
    use super::v170_config::{cfg_read, sync_pages};
    let mut c = account();
    let x = "xpool.near";
    let s = json!({"venues": [{"id": x, "idx": 30, "family": "RheaClassic"}]});
    let v1 = 1 << page_code("venues:1").unwrap();
    sync_pages(&mut c, &cfg_read(1, &s, json!([]), 0, ALL_PAGES & !v1), ALL_PAGES & !v1, NEAR, T0);
    assert!(c.get_effective_venues().iter().all(|v| v.id.as_str() != x), "venues:1 unread: no row");
    let via_x = vec![Op::FtTransferCall {
        token: a(MEME),
        receiver_id: a(x),
        amount: U128(1000),
        msg: rhea_msg(MEME, "wrap.near", 5),
        gas: U64(150 * TGAS),
    }];
    // a swap into X is an `ft_transfer_call` on the token whose `receiver_id` is X
    let sent_x = || {
        get_created_receipts().iter().flat_map(|r| r.actions.iter()).any(|act| match act {
            near_sdk::mock::MockAction::FunctionCallWeight { method_name, args, .. } => {
                method_name == b"ft_transfer_call"
                    && near_sdk::serde_json::from_slice::<Value>(args).is_ok_and(|v| v["receiver_id"] == x)
            }
            _ => false,
        })
    };
    assert_eq!(trade(&mut c, via_x.clone(), T0 + 1), "E_BAD_DEX", "a device trade");
    assert!(!sent_x(), "nothing sent");
    assert_eq!(try_place(&mut c, &[x], T0 + 2), "E_BAD_DEX", "an order naming it");
    let id = place(&mut c, &[RHEA], T0 + 3);
    assert_eq!(fire(&mut c, id, via_x.clone(), true, T0 + 4), "E_BAD_DEX", "a stored order's fire");
    assert!(!sent_x(), "nothing sent");
    sync_pages(&mut c, &cfg_read(1, &s, json!([]), 0, v1), v1, NEAR, T0 + 5);
    let id = place(&mut c, &[x], T0 + 6);
    assert_eq!(fire(&mut c, id, via_x, true, T0 + 7), "ok");
    assert!(sent_x(), "sent through X");
}

/// 5d2 nit 1: `learn` and an install never give a key a slot another `rl` entry holds.
#[test]
fn nit1_rl_never_gives_two_keys_one_slot() {
    use crate::platform::roles::{learn, remember_install, stored, NO_SLOT};
    let _c = account();
    let k2: PublicKey = super::v170_config::key(2).parse().unwrap();
    let k3: PublicKey = super::v170_config::key(3).parse().unwrap();
    list_relayer(&auto_pk(), 40);
    cx(me().as_str(), None, 0, T0);
    remember_install(&auto_pk(), &[auto_pk()]);
    assert_eq!(rl_entry(&auto_pk()), Some(40));
    remember_install(&k2, &[auto_pk(), k2.clone()]);
    learn(&mut stored(), &[(String::from(&k2), 40)]);
    assert_eq!(rl_entry(&k2), Some(NO_SLOT), "learn skips a held slot");
    list_relayer(&k3, 40);
    cx(me().as_str(), None, 0, T0);
    remember_install(&k3, &[auto_pk(), k2.clone(), k3.clone()]);
    assert_eq!(rl_entry(&k3), Some(NO_SLOT), "an install skips a held slot");
}

// ======================= 5d2 review 2: the seed's budget, sizes, events =======================

/// The bytes one `rl` record adds when a seed writes it for the first key (measured in the mocked
/// VM, pinned in `rl_sizes_are_pinned_for_wp8`): ed25519.
const RL_FIRST_ED25519: u128 = 91;

fn byte_cost() -> u128 {
    env::storage_byte_cost().as_yoctonear()
}

/// `n` keys of one curve (ed25519, or secp256k1: the 65 B kind).
fn role_keys(n: u8, secp: bool) -> Vec<PublicKey> {
    (1..=n)
        .map(|i| {
            let (curve, len) = if secp { ("secp256k1", 64) } else { ("ed25519", 32) };
            format!("{curve}:{}", near_sdk::bs58::encode(vec![i; len]).into_string()).parse().unwrap()
        })
        .collect()
}

/// The relayer role set as code before 1.7.0 leaves it: `keys`, no `rl`.
fn role_set_as_160(keys: &[PublicKey]) {
    cx(me().as_str(), None, 0, T0);
    crate::save_relayer_keys(keys);
    env::storage_remove(b"rl");
}

/// `receive_allocation` paying `paid`; the storage bytes it added.
fn allocate_paying(c: &mut TradingAccount, paid: u128) -> u64 {
    super::v170_config::from_factory(paid, "tt.near");
    let before = env::storage_usage();
    c.receive_allocation();
    env::storage_usage() - before
}

fn rl_missing(event: &str) -> Value {
    super::v170_config::events(event).last().map(|d| d["rl_missing"].clone()).unwrap_or(Value::Null)
}

/// A sync through the callback body; the storage bytes it added.
fn sync_measured(c: &mut TradingAccount, raw: &[u8], deposit: u128, now: u64) -> i64 {
    super::v170_config::sync_ctx(now);
    let before = env::storage_usage();
    c.apply_platform_pages(raw, ALL_PAGES, deposit);
    env::storage_usage() as i64 - before as i64
}

/// Review 2, B1 (the budget's boundaries, both paths): a seed is paid from what the payment
/// leaves, to the yocto. The allocation: paid = the allocation's own bytes + the entry's writes
/// it; one yocto less writes nothing (`rl` stays absent). A sync: deposit = its records' growth +
/// the entry's writes it; one yocto less applies the records and writes no entry.
#[test]
fn seed_budget_boundaries_at_the_allocation_and_at_a_sync() {
    let entry = RL_FIRST_ED25519 * byte_cost();
    let mut c = new_account();
    let used = allocate_paying(&mut c, NEAR) as u128 * byte_cost();
    assert_eq!(rl_entry(&auto_pk()), None, "no relayer key: nothing to seed");
    let mut got = vec![];
    for paid in [used + entry, used + entry - 1] {
        let mut c = new_account();
        install_as_160(&mut c, &auto_pk());
        allocate_paying(&mut c, paid);
        got.push((rl_entry(&auto_pk()), rl_missing("config_allocated")));
    }
    assert_eq!(got, vec![(Some(255), json!(0)), (None, json!(1))], "the allocation");
    // a sync whose records grow (a pending addition, follow on): its own growth first
    let k = String::from(&auto_pk());
    let raw = cfg(1, json!({"relayer": {"keys": [{"idx": 40, "key": k}]}}), json!([]));
    let mut twin = new_account();
    allocated();
    let grew = sync_measured(&mut twin, &raw, NEAR, T0 + 2);
    assert!(grew > 0, "the pending addition grows pq: {grew}");
    let records = grew as u128 * byte_cost();
    let mut got = vec![];
    for deposit in [records + entry, records + entry - 1] {
        let mut c = new_account();
        install_as_160(&mut c, &auto_pk());
        allocated();
        sync_at(&mut c, &raw, deposit, T0 + 2);
        let d = synced();
        assert_eq!(d["mode"], "full", "the records themselves are paid: {d}");
        got.push((rl_entry(&auto_pk()), d["rl_missing"].clone()));
    }
    assert_eq!(got, vec![(Some(40), json!(0)), (None, json!(1))], "the sync");
}

/// Review 2, B2: a seed that isn't paid leaves an existing `rl` byte for byte and the account's
/// storage unchanged: through a sync with no deposit, through a seed one yocto short, and in the
/// final judge itself (write, measure, put back), which stays right whatever the protocol charges
/// per record.
#[test]
fn unpaid_seed_leaves_an_existing_rl_untouched() {
    use crate::platform::roles::{seed, stored, write_within};
    let mut c = account();
    let k2 = role_keys(2, false).pop().unwrap();
    cx(me().as_str(), None, 0, T0);
    crate::save_relayer_keys(&[auto_pk(), k2.clone()]);
    let before = env::storage_read(b"rl").unwrap();
    sync_at(&mut c, &cfg(1, json!({}), json!([])), 0, T0 + 1);
    assert_eq!(
        (env::storage_read(b"rl").unwrap(), synced()["rl_missing"].clone()),
        (before.clone(), json!(1))
    );
    // the second key's entry adds 39 B to the record that exists
    let cost = 39 * byte_cost();
    cx(me().as_str(), None, 0, T0 + 2);
    let usage = env::storage_usage();
    assert_eq!(seed(&mut stored(), &[auto_pk(), k2.clone()], cost - 1), 1);
    assert_eq!((env::storage_read(b"rl").unwrap(), env::storage_usage()), (before.clone(), usage));
    let mut longer = before.clone();
    longer.extend([0u8; 39]);
    assert!(!write_within(Some(&before), &longer, cost - 1), "one yocto short");
    assert_eq!((env::storage_read(b"rl").unwrap(), env::storage_usage()), (before.clone(), usage));
    assert!(write_within(Some(&before), &longer, cost), "paid to the yocto");
    assert_eq!((env::storage_read(b"rl").unwrap(), env::storage_usage()), (longer, usage + 39));
}

/// Review 2, B3: an `rl` this code can't read (a later layout: another first byte; or v1 bytes
/// that don't decode) is never overwritten by a seed, whatever is paid, at the allocation or at
/// a sync.
#[test]
fn seed_never_overwrites_an_rl_it_cannot_read() {
    for bytes in [vec![RECORD_V1 + 1, 7, 7, 7], vec![RECORD_V1, 0xFF, 0xFF, 0xFF, 0xFF]] {
        let mut c = new_account();
        install_as_160(&mut c, &auto_pk());
        env::storage_write(b"rl", &bytes);
        allocate_paying(&mut c, NEAR);
        assert_eq!(env::storage_read(b"rl"), Some(bytes.clone()), "the allocation");
        sync_at(&mut c, &cfg(1, json!({}), json!([])), NEAR, T0 + 1);
        assert_eq!(env::storage_read(b"rl"), Some(bytes.clone()), "a paid sync");
        assert_eq!(synced()["rl_missing"], json!(0), "nothing a paid sync could add");
    }
}

/// Review 2, A2 / B4: the bytes a seed adds, pinned for WP8 (it sizes the factory's payment from
/// them; measured in the mocked VM). A borsh `PublicKey` is 37 B (ed25519: a 4 B length, the
/// curve byte, 32 B) or 69 B (secp256k1), so an entry is 39 or 71 B; the record with its key and
/// the protocol's per-record bytes is 52 B + its entries. A first ed25519 key: 91 B; 8: 364 B.
/// The worst case, 8 secp256k1 keys with no `rl` before: 620 B (0.0062 N at 1e19 yocto per
/// byte). With the fixed allocation (2,058 B) in one `receive_allocation`: 2,678 B, 0.02678 N.
#[test]
fn rl_sizes_are_pinned_for_wp8() {
    use crate::platform::roles::{seed, stored};
    const ALLOCATION: u64 = 2_058;
    const ALLOCATION_AND_8_KEYS: u64 = ALLOCATION + 620;
    let mut sizes = vec![];
    for (secp, n) in [(false, 1), (false, 8), (true, 1), (true, 8)] {
        let _c = new_account();
        let keys = role_keys(n, secp);
        role_set_as_160(&keys);
        let before = env::storage_usage();
        assert_eq!(seed(&mut stored(), &keys, u128::MAX), 0);
        sizes.push(env::storage_usage() - before);
    }
    assert_eq!(sizes, vec![RL_FIRST_ED25519 as u64, 364, 123, 620]);
    assert_eq!(620 * byte_cost(), 62 * NEAR / 10_000, "0.0062 N for the worst case");
    let mut c = new_account();
    assert_eq!(allocate_paying(&mut c, NEAR), ALLOCATION, "the fixed allocation alone");
    let mut c = new_account();
    let keys = role_keys(8, true);
    role_set_as_160(&keys);
    let added = allocate_paying(&mut c, NEAR);
    assert_eq!(rl_missing("config_allocated"), json!(0));
    assert_eq!(added, ALLOCATION_AND_8_KEYS, "the fixed allocation + 8 secp256k1 entries");
    assert_eq!(ALLOCATION_AND_8_KEYS as u128 * byte_cost(), 2_678 * NEAR / 100_000, "0.02678 N");
    // and exactly that payment is enough
    let mut c = new_account();
    role_set_as_160(&keys);
    allocate_paying(&mut c, ALLOCATION_AND_8_KEYS as u128 * byte_cost());
    assert_eq!(rl_missing("config_allocated"), json!(0));
}

/// Review 2, B5: a role set held only as the legacy single automation key (state from before the
/// role set existed, v1.4.1 and earlier) is seeded too.
#[test]
fn legacy_single_automation_key_is_seeded() {
    let mut c = new_account();
    install_as_160(&mut c, &auto_pk());
    env::storage_remove(crate::K_RELAYER_KEYS);
    assert!(env::storage_has_key(crate::K_AUTOMATION), "the legacy record");
    allocate_paying(&mut c, NEAR);
    assert_eq!((rl_entry(&auto_pk()), rl_missing("config_allocated")), (Some(255), json!(0)));
}

/// Review 2, B6: one paid sync both writes the missing entry and binds the refusal it carries
/// (the seed runs before the slot is learned): a follow-off account, its key's addition only
/// available, the refusal in the same read.
#[test]
fn one_paid_sync_seeds_the_entry_and_binds_the_refusal() {
    let mut c = new_account();
    install_as_160(&mut c, &auto_pk());
    allocated();
    owner(T0 + 1);
    c.owner_set_follow(false);
    let id = place(&mut c, &[DCL], T0 + 2);
    let k = String::from(&auto_pk());
    let listed = json!({"relayer": {"keys": [{"idx": 40, "key": k}]}});
    let refusal = json!([{"at": "1", "relayer": {"key": k, "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(1, listed, refusal), NEAR, T0 + 3);
    assert_eq!((rl_entry(&auto_pk()), synced()["rl_missing"].clone()), (Some(40), json!(0)));
    assert_eq!(fire(&mut c, id, sell_via(DCL), true, T0 + 4), "E_KEY_REFUSED");
}

/// Review 2, B7 (A7's rule, as the code does it): a relayer key removed and listed again at its
/// own index. An account that holds the key (`rl` names the index) accepts it; an account that
/// applied the index once and doesn't hold the key refuses the re-listing (`index_reused`: its
/// memory can't tell keys apart). WP8 never lists a removed relayer key again.
#[test]
fn a_relisted_key_is_accepted_only_where_the_account_holds_it() {
    let mut got = vec![];
    for holds in [true, false] {
        let mut c = new_account();
        allocated();
        let k = String::from(&auto_pk());
        let s = json!({"relayer": {"keys": [{"idx": 40, "key": k}]}});
        sync_at(&mut c, &cfg(1, s.clone(), json!([])), NEAR, T0);
        if holds {
            owner(T0 + 72 * H + 1);
            c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
            automation_cb(&mut c, auto_pk(), true);
            assert_eq!(rl_entry(&auto_pk()), Some(40));
        }
        sync_at(&mut c, &cfg(2, json!({"relayer": {"keys": []}}), json!([])), NEAR, T0 + 73 * H);
        sync_at(&mut c, &cfg(3, s, json!([])), NEAR, T0 + 74 * H);
        let d = synced();
        let name = format!("relayer:{k}");
        got.push((
            holds,
            super::v170_config::refused(&d, &name),
            super::v170_config::listed(&d, "applied", &name),
        ));
    }
    // C70-22: the accepted re-listing applies at the sync that reads it (no wait)
    assert_eq!(got, vec![(true, None, true), (false, Some("index_reused".to_string()), false)]);
}

/// Review 2, B8: a refusal naming an index only another key's applied addition holds (that key
/// isn't installed here, so `rl` has nothing for it) is not mapped to that index: the applied
/// key's slot is never refused by another key's name.
#[test]
fn a_refusal_never_takes_an_index_another_keys_applied_addition_holds() {
    let mut c = new_account();
    allocated();
    let k1 = super::v170_config::key(1);
    let s = json!({"relayer": {"keys": [{"idx": 40, "key": k1}]}});
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), NEAR, T0);
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), NEAR, T0 + 72 * H);
    assert_eq!(rl_entry(&k1.parse().unwrap()), None, "not installed here");
    let refusal =
        json!([{"at": "2", "relayer": {"key": super::v170_config::key(2), "idx": 40, "refused": true}}]);
    sync_at(&mut c, &cfg(2, s, refusal), 0, T0 + 73 * H);
    let why = super::v170_config::refused(&synced(), "restrict:relayer@2");
    assert_eq!((why.as_deref(), eff().key_refused(40)), (Some("index_reused"), false));
}

/// Review 2, A3 (m3), each way of holding the named key: a refusal that names an index another
/// key holds here (K1's applied addition at 40) is `held_key_unbound` when this account holds the
/// refused key, by an `rl` entry alone (a retired key, any slot) or by the role set alone (a key
/// installed before 1.7.0, no entry yet), and `index_reused` when it holds it in neither.
#[test]
fn a_refusal_this_account_cannot_bind_says_whether_it_holds_the_key() {
    let mut got = vec![];
    for held in ["rl only", "role set only", "neither"] {
        let mut c = new_account();
        allocated();
        let (k1, k2) = (super::v170_config::key(1), role_keys(2, false).pop().unwrap());
        let s = json!({"relayer": {"keys": [{"idx": 40, "key": k1}]}});
        sync_at(&mut c, &cfg(1, s.clone(), json!([])), NEAR, T0);
        sync_at(&mut c, &cfg(1, s.clone(), json!([])), NEAR, T0 + 72 * H);
        cx(me().as_str(), None, 0, T0 + 72 * H + 1);
        match held {
            "rl only" => crate::platform::roles::remember_install(&k2, std::slice::from_ref(&k2)),
            "role set only" => crate::save_relayer_keys(std::slice::from_ref(&k2)),
            _ => {}
        }
        let refusal = json!([{"at": "2", "relayer": {"key": String::from(&k2), "idx": 40, "refused": true}}]);
        sync_at(&mut c, &cfg(2, s, refusal), 0, T0 + 73 * H);
        let why = super::v170_config::refused(&synced(), "restrict:relayer@2").unwrap_or_default();
        got.push((held, why, eff().key_refused(40)));
    }
    assert_eq!(
        got,
        vec![
            ("rl only", "held_key_unbound".to_string(), false),
            ("role set only", "held_key_unbound".to_string(), false),
            ("neither", "index_reused".to_string(), false)
        ]
    );
}

/// Review 2, A1 / B9: a seed that wasn't paid is visible: `rl_missing` in `config_allocated` and
/// `config_synced` counts the relayer role keys still without an `rl` entry (always present; the
/// seed is all or nothing), so the executor sends one paid sync.
#[test]
fn rl_missing_is_reported_in_both_events() {
    let keys = role_keys(2, false);
    // the fixed allocation's bytes, then a payment one yocto short of the two entries
    let mut probe = new_account();
    let used = allocate_paying(&mut probe, NEAR) as u128 * byte_cost();
    let mut c = new_account();
    role_set_as_160(&keys);
    let two = (RL_FIRST_ED25519 + 39) * byte_cost();
    allocate_paying(&mut c, used + two - 1);
    assert_eq!(rl_missing("config_allocated"), json!(2), "all or nothing");
    sync_at(&mut c, &cfg(1, json!({}), json!([])), 0, T0 + 1);
    assert_eq!(synced()["rl_missing"], json!(2), "an unpaid sync");
    sync_at(&mut c, &cfg(1, json!({}), json!([])), two, T0 + 2);
    assert_eq!(synced()["rl_missing"], json!(0), "the paid sync");
    sync_at(&mut c, &cfg(1, json!({}), json!([])), 0, T0 + 3);
    assert_eq!(synced()["rl_missing"], json!(0));
    assert!(keys.iter().all(|k| rl_entry(k) == Some(255)));
    // seeded at the allocation: 0 there
    let mut c = new_account();
    role_set_as_160(&keys);
    allocate_paying(&mut c, used + two);
    assert_eq!(rl_missing("config_allocated"), json!(0));
}

/// Review 2 recheck (nit 4's `Lookup`; mutants 22, 24 and 29 of 17-review2-red.txt passed every test
/// at 3e3693d6): a seed gives each key the slot an install would, by itself. At the allocation no
/// sync follows to learn a slot, so what the seed writes is what the account holds: an applied
/// addition's index; the index of an addition pending in `pq` (found by its value hash, the last
/// slot included); `NO_SLOT` for a key the platform never listed; and never a slot another entry
/// holds (two keys listed at one index: the first takes it).
#[test]
fn a_seed_gives_each_key_the_slot_an_install_would() {
    use crate::platform::roles::NO_SLOT;
    let keys = role_keys(5, false);
    let (applied, pending, unlisted, second, synced_in) = (&keys[0], &keys[1], &keys[2], &keys[3], &keys[4]);
    let mut c = new_account();
    // before the allocation (no role key yet): C70-22, a paid sync applies a published addition at once
    let item = format!("relayer:{}", String::from(synced_in));
    let add = json!({"relayer": {"keys": [{"idx": 222, "key": String::from(synced_in)}]}});
    sync_at(&mut c, &cfg(1, add, json!([])), NEAR, T0);
    assert!(super::v170_config::listed(&synced(), "applied", &item), "applied at once: {}", synced());
    assert!(c.get_platform_state().pending.is_empty());
    // `pq` can hold a relayer addition only as code before the no-wait rule left it: written as that code did
    // (at the last slot: the lookup reads every addition slot)
    let k = ItemKey::new(S_RELAYER, RELAYER_ADD, &String::from(pending));
    let hash = crate::platform::machine::hash_val(&Val::Key(Some(223)));
    with_records(|r| r.pq.items.push(Pending { key: k, hash, eta: T0 + 72 * H }));
    list_relayer(applied, 40);
    list_relayer(second, 40);
    role_set_as_160(&keys);
    allocate_paying(&mut c, NEAR);
    assert_eq!(rl_missing("config_allocated"), json!(0));
    assert_eq!(
        [rl_entry(applied), rl_entry(pending), rl_entry(unlisted), rl_entry(second), rl_entry(synced_in)],
        [Some(40), Some(223), Some(NO_SLOT), Some(NO_SLOT), Some(222)]
    );
}

/// Review 2 recheck (nit 1's lower bound; mutants 32 and 33 passed every test at 3e3693d6): over
/// an `rl` that exists, a second key's entry adds its 39 value bytes and nothing else, so the cheap
/// bound and the final judge meet at the same yocto: a payment of exactly those bytes writes the
/// entry, one yocto less writes nothing.
#[test]
fn a_seed_over_an_existing_rl_is_paid_to_the_yocto() {
    use crate::platform::roles::{seed, stored, NO_SLOT};
    let _c = account();
    let k2 = role_keys(2, false).pop().unwrap();
    cx(me().as_str(), None, 0, T0);
    let members = vec![auto_pk(), k2.clone()];
    crate::save_relayer_keys(&members);
    let (before, usage) = (env::storage_read(b"rl").unwrap(), env::storage_usage());
    let cost = 39 * byte_cost();
    assert_eq!(seed(&mut stored(), &members, cost - 1), 1, "one yocto short");
    assert_eq!((env::storage_read(b"rl").unwrap(), env::storage_usage()), (before, usage));
    assert_eq!(seed(&mut stored(), &members, cost), 0, "paid to the yocto");
    assert_eq!((rl_entry(&k2), env::storage_usage()), (Some(NO_SLOT), usage + 39));
}

// ======================= config v1: the plan's §3.5 defaults =======================

/// Config v1 (plan §3.5 defaults; the contracts lane, 2026-10-05): with no publication every
/// wired check behaves as 1.6.0 except the plan's three listed defaults: O-07 (512 B triggers),
/// O-08 (128 open orders) and Q20 (a 150 bps loss bound for cross-chain withdraws). Checked on a
/// fresh account (no record) and on an allocated one after an empty sync. The defaults it checks:
/// 1. the venue table: every base venue `enabled`, `orderable`, `chain_leg`, `relayer`, no leg-2
///    floor, `max_gas_tgas` = 1.6.0's per-kind caps (Rhea 200, DCL 150, Plach 265);
/// 2. swap gas: each cap passes, one TGas over is E_GAS (1.6.0);
/// 3. the fee: the creation fee (100 bps) reserved;
/// 4. relayer fires: a sell and a buy run (no key refused, every feature on);
/// 5. the tax gate: the compiled templates at 5 TGas;
/// 6. placement: 512 B triggers (O-07; 513 refused), a 90-day TTL (1.6.0), 128 open orders
///    (O-08; the 129th refused);
/// 7. the 15 limits: 128, 90 d, 512 B, 64 routes, sweep 32, both levers off, 1 N, 4 lanes,
///    0.9 N, 75 h, 200, 2;
/// 8. 1Click: the manager key, slippage 100 bps (1.6.1), loss 150 bps (Q20), intents.near;
/// 9. home: the nine compiled EVM chains (owner.rs's forms, 1.6.0).
#[test]
fn effective_defaults_equal_config_v1() {
    for synced_v1 in [false, true] {
        let mut c = new_account();
        owner(T0);
        c.owner_set_automation_key(auto_pk(), U128(NEAR), None, None);
        automation_cb(&mut c, auto_pk(), true);
        if synced_v1 {
            allocated();
            sync_at(&mut c, &cfg(1, json!({}), json!([])), 0, T0);
            assert_eq!(synced()["venues_off"], json!([]));
        }
        let ctx = format!("synced_v1 = {synced_v1}");
        // 1. the venue table
        for v in c.get_effective_venues() {
            assert!(
                v.enabled && v.orderable && v.chain_leg && v.relayer && v.leg2_min_gas_tgas == 0,
                "{ctx}"
            );
        }
        let caps: Vec<u32> = c.get_effective_venues().iter().map(|v| v.max_gas_tgas).collect();
        assert_eq!(
            caps,
            vec![MAX_SWAP_GAS_RHEA as u32, MAX_SWAP_GAS_DCL as u32, MAX_SWAP_GAS_PLACH as u32],
            "{ctx}"
        );
        // 2. swap gas: 1.6.0's caps, exactly
        for (i, (v, cap)) in [(RHEA, MAX_SWAP_GAS_RHEA), (DCL, MAX_SWAP_GAS_DCL), (PLACH, MAX_SWAP_GAS_PLACH)]
            .into_iter()
            .enumerate()
        {
            let t = T0 + 10 + 2 * i as u64;
            // at the transaction's gas, so the venue's cap binds, not the prepaid (Plach's 265 needs past 300
            // above GAS_CALLBACK 10)
            let g = crate::tests::MOCK_PREPAID_TGAS;
            assert_eq!(trade_at(&mut c, sell_via_gas(v, cap), t, g), "ok", "{ctx} {v}");
            assert_eq!(trade_at(&mut c, sell_via_gas(v, cap + 1), t + 1, g), "E_GAS", "{ctx} {v}");
        }
        // 3. the fee
        assert_eq!(device_buy(&mut c, NEAR / 10, T0 + 20), "ok");
        assert_eq!(reserved_fee(), NEAR / 1_000, "{ctx}: 100 bps");
        // 4-5. relayer fires: a sell and a buy, through the compiled taxed list at 5 TGas
        let sell = place(&mut c, &[DCL], T0 + 21);
        assert_eq!(fire(&mut c, sell, sell_via(DCL), true, T0 + 22), "ok", "{ctx}");
        let buy = place_buy_of(&mut c, "ribbit.nearlytrade.near", T0 + 23);
        assert_eq!(fire(&mut c, buy, buy_ops_of("ribbit.nearlytrade.near"), true, T0 + 24), "ok", "{ctx}");
        assert_eq!(tax_view_of("ribbit.nearlytrade.near"), Some(("get_tax".into(), 5)), "{ctx}");
        // 6. placement: 512 B (O-07), any expiry (WP6: T15 removed), 256 open orders (O-08, C70-29)
        let far = T0 + 30 * DAY;
        assert_eq!(place_meta(&mut c, "x".repeat(512), far, T0 + 25), "ok", "{ctx}");
        assert_eq!(place_meta(&mut c, "x".repeat(513), far, T0 + 25), "E_BAD_ORDER", "{ctx}");
        assert_eq!(place_meta(&mut c, "{}".into(), u64::MAX, T0 + 26), "ok", "{ctx}");
        let open = c.get_orders().len();
        // each placement's prepaid gas is charged: room for 256 of them
        c.caps = Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(1_000 * NEAR) };
        for i in open..256 {
            assert_eq!(place_meta(&mut c, "{}".into(), far, T0 + 30 + i as u64), "ok", "{ctx} {i}");
        }
        assert_eq!(place_meta(&mut c, "{}".into(), far, T0 + 290), "E_ORDER_LIMIT", "{ctx}: the 257th");
        // 7. the 15 limits
        let d = c.dispatch(T0 + 300);
        let off = u32::MAX as u128;
        assert_eq!(
            (0..N_LIMITS).map(|i| d.limit(i)).collect::<Vec<_>>(),
            vec![256, 0, 512, 64, 32, 5, off, NEAR, 4, 0, 75, 200, 2, 1_000, 10],
            "{ctx}"
        );
        // 8. 1Click (Q20: the loss bound)
        let mut v1 = crate::intents::default_oneclick();
        v1.max_loss_bps = 150;
        assert_eq!(crate::intents::effective_oneclick(), v1, "{ctx}");
        assert_eq!(
            (v1.max_slippage_bps, v1.keys.clone()),
            (100, vec![crate::intents::ONECLICK_MANAGER_KEY.to_string()])
        );
        assert!(!c.get_effective_oneclick_config().owner_set);
        // 9. home
        assert_eq!(crate::platform::home_chains(), COMPILED_HOME.map(String::from).to_vec(), "{ctx}");
        // no relayer key refused, every feature on, the creation fee
        assert!(!d.key_refused(&auto_pk()) && (0..FEATURES.len() as u8).all(|b| d.feature(b)), "{ctx}");
        assert_eq!(d.fee_bps(), 100);
    }
}
