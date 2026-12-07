//! v1.7.0 WP5 5e, the review's fix pass (docs/audit/v170-wp5e-review.md): M1 (a sell never sends
//! wNEAR), M2 (a removed overlay venue stays as a recovery-only row; an overlapping newcomer is
//! refused by name), M3 (the published fee recipient is refused), m1 (`on_nearrr_before`'s own gas),
//! m2 (a venue-off refusal logs `send_refused` only), m3 (`on_chain_start` fails closed), n3, and
//! the tests for the review's surviving mutants (m4). The fix tests failed on the merge 92a5b0b6
//! (contracts/audit-evidence/v170/wp5e/6-fix-red.txt); every m4 test kills its mutant
//! (7-fix-mutants.txt).
use super::v170_config::{cfg, events, listed, refused, sync_at, synced};
use super::v170_deliver::deliver;
use super::v170_frozen::{self, *};
use super::*;
use crate::platform::controls::OverrideState;
use crate::platform::model::*;
use crate::platform::records::*;
use near_sdk::serde_json::{json, Value};

const H: u64 = 3_600 * 1_000_000_000;
const DAY: u64 = 24 * H;

fn curve_sell(venue: &str, market: &str, quote: Option<&str>, amount: u128) -> Op {
    Op::CurveSell(crate::venues::CurveTrade {
        venue: a(venue),
        market: Some(market.into()),
        quote: quote.map(a),
        amount: U128(amount),
        min_out: U128(1),
        max_out: None,
        gas: U64(100 * TGAS),
        setup: false,
    })
}

/// `get_effective_venues` as JSON, the row of `id` (Null if absent).
fn eff_row(c: &TradingAccount, id: &str) -> Value {
    let rows = near_sdk::serde_json::to_value(c.get_effective_venues()).unwrap();
    rows.as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or(Value::Null)
}

/// Publishes `v` at `seq` and syncs (C70-22: a widening applies at the sync that reads it).
fn publish_applied(c: &mut TradingAccount, seq: u64, v: &Value, at: u64) {
    sync_at(c, &cfg(seq, v.clone(), json!([])), NEAR, at);
}

fn transfers() -> Vec<(String, u128)> {
    get_created_receipts()
        .into_iter()
        .flat_map(|r| {
            let to = r.receiver_id.to_string();
            r.actions.into_iter().filter_map(move |x| match x {
                MockAction::Transfer { deposit, .. } => Some((to.clone(), deposit.as_yoctonear())),
                _ => None,
            })
        })
        .collect()
}

// ======================= M1: a sell never sends wNEAR =======================

/// Review M1 (D-1): an overlay entry whose `token_rule` admits wNEAR (`exact: [wrap.near]`, or
/// `under: [near]`) would let a typed CurveSell move wNEAR to that venue outside the trade and
/// daily caps (a sell's input counts as no spend). A sell's token is never wNEAR: E_CURVE_MARKET,
/// nothing sent, on a plain execute, with a wrap in the same execute, and as a Chain leg. The raw
/// transfer of the same wNEAR stays counted (E_CAP_TRADE); a token the rule admits still sells.
#[test]
fn m1_a_sell_never_sends_wnear_through_a_token_rule() {
    use crate::venues::{AidolsPad, FactoryPad};
    let mut c = account_with(&[]);
    overlay(PAD, 1, |s| {
        *s = VenueSpec::default_for(DexKind::AidolsCurve(AidolsPad::Near), Some(1));
        s.quote = Some(a(Q));
        s.token_rule = Some(rule(&[], &["wrap.near", "x.tkn.near"]));
    });
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 1);
    let typed =
        outcome(|| exec(&mut c, vec![curve_sell(PAD, "wrap.near", Some(Q), 9 * NEAR)], "m1a", 2 * NEAR));
    assert_eq!(typed, "E_CURVE_MARKET", "an Aidols-family sell of wNEAR");
    assert!(!sent("wrap.near", Some("ft_transfer_call")));
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 2);
    let raw = Op::FtTransferCall {
        token: a("wrap.near"),
        receiver_id: a(PAD),
        amount: U128(9 * NEAR),
        msg: crate::venues::aidols::msg(None, 1),
        gas: U64(100 * TGAS),
    };
    // v1.7 (WP1, A-01): the raw form reaches no curve venue at all
    assert_eq!(outcome(|| exec(&mut c, vec![raw], "m1b", 2 * NEAR)), "E_RAW_TRANSFER", "the raw form");
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 3);
    let ok_sell =
        outcome(|| exec(&mut c, vec![curve_sell(PAD, "x.tkn.near", Some(Q), 1_000)], "m1c", 2 * NEAR));
    assert_eq!(ok_sell, "ok", "a token the rule admits");
    // Vista launch, `under: [near]` (reads like "this pad's tokens are <name>.near")
    let mut c = account_with(&[]);
    overlay("launch2.near", 2, |s| {
        *s = VenueSpec::default_for(DexKind::FactoryCurve(FactoryPad::VistaLaunch), Some(2));
        s.token_rule = Some(rule(&["near"], &[]));
    });
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 4);
    let typed = outcome(|| {
        exec(&mut c, vec![curve_sell("launch2.near", "wrap.near", None, 9 * NEAR)], "m1d", 2 * NEAR)
    });
    assert_eq!(typed, "E_CURVE_MARKET", "a Vista-family sell of wNEAR");
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 5);
    let both = outcome(|| {
        exec(
            &mut c,
            vec![
                Op::NearDeposit { amount: U128(9 * NEAR) },
                curve_sell("launch2.near", "wrap.near", None, 9 * NEAR),
            ],
            "m1e",
            2 * NEAR,
        )
    });
    assert_eq!(both, "E_CURVE_MARKET", "wrap + sell in one execute");
    assert!(!sent("wrap.near", None));
    // as a Chain's leg 1 (wNEAR -> Q at the overlay pad, then Q -> OUT on DCL)
    let mut c = account_with(&[]);
    overlay(PAD, 1, |s| {
        *s = VenueSpec::default_for(DexKind::AidolsCurve(AidolsPad::Near), Some(1));
        s.quote = Some(a(Q));
        s.token_rule = Some(rule(&[], &["wrap.near"]));
    });
    let mut leg1 = curve(PAD, Some("wrap.near"), 9 * NEAR, 100, 60);
    leg1.quote = Some(a(Q));
    let mut ch = chain_buy(RHEA, DCL);
    ch.leg1 = chain::ChainLeg::CurveSell(leg1);
    ctx(me().as_str(), 0, 20 * NEAR, T0 + 6);
    let leg = outcome(|| exec(&mut c, vec![Op::Chain(Box::new(ch))], "m1f", 2 * NEAR));
    assert_eq!(leg, "E_CURVE_MARKET", "a Chain leg");
}

// ======================= M2: removed and overlapping overlay venues =======================

/// Review M2 (D-2, case 1): an overlay venue the publication drops stays as a recovery-only row:
/// `config_synced.venues_off` names it with every flag, `get_effective_venues` lists it at its
/// index with every flag off and `removed: true`; recovery and claims resolve it (DexWithdraw,
/// a Kelytra withdraw); no trade, order fire or override uses it (E_VENUE_OFF names it; an
/// override is E_UNKNOWN_VENUE); the user can still cancel the order armed on it.
#[test]
fn m2_a_delisted_overlay_venue_stays_for_recovery() {
    let mut c = account_with(&[]);
    let both = json!({"venues": [
        {"id": "rhea2.near", "idx": 0, "family": "RheaClassic"},
        {"id": KELYTRA, "idx": 1, "family": "Kelytra"}]});
    publish_applied(&mut c, 1, &both, T0);
    assert_eq!(eff_row(&c, "rhea2.near")["enabled"], true, "listed and applied");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 72 * H + 1);
    let id = c
        .place_order(
            a(MEME),
            a("wrap.near"),
            U128(1000),
            U128(5),
            "{}".into(),
            U64(T0 + 30 * DAY),
            vec![a("rhea2.near")],
        )
        .0;
    sync_at(&mut c, &cfg(2, json!({"venues": []}), json!([])), NEAR, T0 + 73 * H);
    let d = synced();
    for v in ["rhea2.near", KELYTRA] {
        assert!(listed(&d, "applied", &format!("venues:{v}")), "{d}");
        assert!(listed(&d, "venues_off", &format!("{v}:enabled+orderable+chain_leg+relayer")), "{v}: {d}");
    }
    let r = eff_row(&c, "rhea2.near");
    assert_eq!(
        (&r["index"], &r["enabled"], &r["orderable"], &r["chain_leg"], &r["relayer"], &r["removed"]),
        (&json!(32), &json!(false), &json!(false), &json!(false), &json!(false), &json!(true)),
        "a recovery-only row: {r}"
    );
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 74 * H);
    let rec = vec![Op::DexWithdraw { dex: a("rhea2.near"), token: a(MEME), amount: None }];
    assert_eq!(outcome(|| exec(&mut c, rec, "r1", 2 * NEAR)), "ok", "recovery on the removed venue");
    assert!(sent("rhea2.near", Some("claim_lostfound")));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 74 * H + 1);
    let claim = vec![Op::CurveClaim(crate::venues::CurveClaim {
        venue: a(KELYTRA),
        action: crate::venues::ClaimAction::KelytraWithdraw,
        market: None,
        token: Some(a("wrap.near")),
        amount: Some(U128(5)),
    })];
    assert_eq!(outcome(|| exec(&mut c, claim, "r2", 2 * NEAR)), "ok", "a Kelytra withdraw");
    assert!(sent(KELYTRA, Some("withdraw")));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 74 * H + 2);
    let trade = vec![sell_on("rhea2.near", classic_msg(MEME, "wrap.near", Some(1000), 5))];
    assert_eq!(outcome(|| exec(&mut c, trade.clone(), "t1", 2 * NEAR)), "E_VENUE_OFF:rhea2.near:enabled");
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 74 * H + 3);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), trade),
            None,
            crate::tests::rev(U64(id))
        )),
        "E_VENUE_OFF:rhea2.near:enabled",
        "the armed order"
    );
    ctx("owner.near", 1, 10 * NEAR, T0 + 74 * H + 4);
    let ovr = outcome(|| c.owner_venue_override(a("rhea2.near"), OverrideState::Enabled, Some(U64(2))));
    assert_eq!(ovr, "E_UNKNOWN_VENUE", "no override reaches a removed venue");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 74 * H + 5);
    c.cancel_order(U64(id));
    assert!(c.get_order(U64(id)).is_none(), "the user cancels the order armed on it");
}

/// Review M2 (D-2, case 2; the probe `rev_d2b`): an entry whose identity is corrected in place
/// (the same idx, a new family). C70-22 (no waits): the new form applies at the sync that reads
/// it, at the same index (the id that held it), not `index_reused`; recovery runs as the new
/// family from then on. Another id still never takes a removed entry's index.
#[test]
fn m2_an_entry_retyped_in_place_keeps_recovery_then_comes_back_at_its_index() {
    let mut c = account_with(&[]);
    publish_applied(&mut c, 1, &json!({"venues": [{"id": PAD, "idx": 0, "family": "RheaClassic"}]}), T0);
    let v2 = json!({"venues": [{"id": PAD, "idx": 0, "family": "RheaDcl"}]});
    sync_at(&mut c, &cfg(2, v2, json!([])), NEAR, T0 + 73 * H);
    let d = synced();
    assert_eq!(refused(&d, "venues:pad.near"), None, "{d}");
    assert!(!listed(&d, "pending", "venues:pad.near"), "{d}");
    assert!(listed(&d, "applied", "venues:pad.near"), "{d}");
    let r = eff_row(&c, PAD);
    assert_eq!(
        (&r["index"], &r["family"], &r["enabled"], &r["removed"]),
        (&json!(32), &json!("RheaDcl"), &json!(true), &json!(false)),
        "{r}"
    );
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 74 * H);
    let rec = vec![Op::DexWithdraw { dex: a(PAD), token: a(MEME), amount: None }];
    assert_eq!(outcome(|| exec(&mut c, rec, "r1", 2 * NEAR)), "ok", "recovery runs, as Rhea DCL");
    // removed again (a new venue listed beside), its index is never another id's
    let v3 = json!({"venues": [{"id": "other.near", "idx": 0, "family": "RheaClassic"}]});
    sync_at(&mut c, &cfg(3, v3, json!([])), NEAR, T0 + 147 * H);
    assert_eq!(refused(&synced(), "venues:other.near").as_deref(), Some("index_reused"));
}

/// Review M2 (D-2, case 3): an entry that overlaps a row already there (one venue, two rows) is
/// refused by name (`overlap`), never pending, and the older row stays dispatchable with the order
/// armed on it (5e switched both off). Two newcomers at once: the lower index applies (C70-22: at
/// once), the higher is refused. A newcomer over a removed entry's recovery row is refused too
/// (its recovery stays).
#[test]
fn m2_an_overlapping_newcomer_is_refused_and_the_older_row_stays() {
    let mut c = account_with(&[]);
    let x = json!({"id": "x.f.near", "idx": 0, "family": "RheaClassic"});
    publish_applied(&mut c, 1, &json!({"venues": [x]}), T0);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 72 * H + 1);
    let id = c
        .place_order(
            a(MEME),
            a("wrap.near"),
            U128(1000),
            U128(5),
            "{}".into(),
            U64(T0 + 30 * DAY),
            vec![a("x.f.near")],
        )
        .0;
    let f = json!({"id": "f.near", "idx": 1, "family": {"TokenCurve": "Npad"}});
    let v2 = json!({"venues": [x, f]});
    for at in [T0 + 73 * H, T0 + 146 * H] {
        sync_at(&mut c, &cfg(2, v2.clone(), json!([])), NEAR, at);
        let d = synced();
        assert_eq!(refused(&d, "venues:f.near").as_deref(), Some("overlap"), "{d}");
        assert!(!listed(&d, "pending", "venues:f.near") && !listed(&d, "applied", "venues:f.near"));
    }
    assert_eq!(eff_row(&c, "f.near"), Value::Null);
    assert_eq!(eff_row(&c, "x.f.near")["enabled"], true, "the older row stays");
    ctx_pk(me().as_str(), Some(auto_pk()), 0, T0 + 147 * H);
    let fire = vec![sell_on("x.f.near", classic_msg(MEME, "wrap.near", Some(1000), 5))];
    assert_eq!(
        outcome(|| c.execute_order(
            U64(id),
            crate::tests::out_regs(&c, Some(id), fire),
            None,
            crate::tests::rev(U64(id))
        )),
        "ok",
        "the armed order fires"
    );
    // two newcomers that overlap each other: the lower index applies, the higher is refused
    let v3 = json!({"venues": [x,
        {"id": "g.near", "idx": 2, "family": {"TokenCurve": "Npad"}},
        {"id": "y.g.near", "idx": 3, "family": "RheaClassic"}]});
    sync_at(&mut c, &cfg(3, v3, json!([])), NEAR, T0 + 148 * H);
    let d = synced();
    assert!(listed(&d, "applied", "venues:g.near"), "{d}");
    assert_eq!(refused(&d, "venues:y.g.near").as_deref(), Some("overlap"), "{d}");
    assert!(!listed(&d, "applied", "venues:y.g.near") && eff_row(&c, "y.g.near") == Value::Null, "{d}");
    // x.f.near de-listed: its recovery row still holds its venue against f.near
    sync_at(&mut c, &cfg(4, json!({"venues": [f]}), json!([])), NEAR, T0 + 149 * H);
    let d = synced();
    assert_eq!(refused(&d, "venues:f.near").as_deref(), Some("overlap"), "{d}");
    assert_eq!(eff_row(&c, "x.f.near")["removed"], true);
    // the next sync of the same publication: the recovery row (no longer a live entry) still holds
    sync_at(&mut c, &cfg(5, json!({"venues": [f]}), json!([])), NEAR, T0 + 150 * H);
    let d = synced();
    assert_eq!(refused(&d, "venues:f.near").as_deref(), Some("overlap"), "{d}");
    assert!(!listed(&d, "pending", "venues:f.near"), "{d}");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 151 * H);
    let rec = vec![Op::DexWithdraw { dex: a("x.f.near"), token: a(MEME), amount: None }];
    assert_eq!(outcome(|| exec(&mut c, rec, "r1", 2 * NEAR)), "ok");
}

/// M2, the fix pass's mutant F4: a recovery row holds its index within the sync that makes it:
/// another id published at that index in the same publication (sorting after it, so evaluated
/// after the removal) is refused `index_reused`, never pending.
#[test]
fn m2_a_recovery_row_holds_its_index_within_the_same_sync() {
    let mut c = account_with(&[]);
    publish_applied(&mut c, 1, &json!({"venues": [{"id": "a.near", "idx": 0, "family": "RheaClassic"}]}), T0);
    let b = json!({"venues": [{"id": "b.near", "idx": 0, "family": "RheaClassic"}]});
    sync_at(&mut c, &cfg(2, b, json!([])), NEAR, T0 + 73 * H);
    let d = synced();
    assert!(listed(&d, "applied", "venues:a.near"), "{d}");
    assert_eq!(refused(&d, "venues:b.near").as_deref(), Some("index_reused"), "{d}");
    assert!(!listed(&d, "pending", "venues:b.near"), "{d}");
}

/// Review M2 (the fix-only re-check's mutant R2): a recovery row lets its id take back only the
/// index the row holds, never another tombstoned one (here index 0, which x.near left by a move).
#[test]
fn m2_a_recovery_row_never_takes_another_tombstoned_index() {
    let mut c = account_with(&[]);
    let (x0, w1) = (
        json!({"id": "x.near", "idx": 0, "family": "RheaClassic"}),
        json!({"id": "w.near", "idx": 1, "family": "RheaClassic"}),
    );
    let x2 = json!({"id": "x.near", "idx": 2, "family": "RheaClassic"});
    publish_applied(&mut c, 1, &json!({"venues": [x0, w1]}), T0);
    let moved = json!({"venues": [x2.clone(), w1]});
    sync_at(&mut c, &cfg(2, moved.clone(), json!([])), NEAR, T0 + 73 * H);
    sync_at(&mut c, &cfg(2, moved, json!([])), NEAR, T0 + 146 * H);
    assert_eq!(eff_row(&c, "x.near")["index"], 34, "x.near moved to index 2: index 0 tombstoned, unheld");
    sync_at(&mut c, &cfg(3, json!({"venues": [x2.clone()]}), json!([])), NEAR, T0 + 147 * H);
    assert_eq!(eff_row(&c, "w.near")["removed"], true);
    let w0 = json!({"id": "w.near", "idx": 0, "family": "RheaClassic"});
    sync_at(&mut c, &cfg(4, json!({"venues": [x2, w0]}), json!([])), NEAR, T0 + 148 * H);
    let d = synced();
    assert_eq!(refused(&d, "venues:w.near").as_deref(), Some("index_reused"), "{d}");
    assert_eq!(eff_row(&c, "w.near")["index"], 33, "the recovery row stays at its index");
}

/// Review M2 (the fix-only re-check's mutant R3): an overlay entry that overlaps a BASE row (a
/// factory one label above Rhea DCL) is refused `overlap`, never pending; the base row stays.
#[test]
fn m2_an_overlay_entry_over_a_base_row_is_refused() {
    let mut c = account_with(&[]);
    let f = json!({"venues": [{"id": "ref-labs.near", "idx": 0, "family": {"TokenCurve": "Npad"}}]});
    for at in [T0, T0 + 72 * H] {
        sync_at(&mut c, &cfg(1, f.clone(), json!([])), NEAR, at);
        let d = synced();
        assert_eq!(refused(&d, "venues:ref-labs.near").as_deref(), Some("overlap"), "{d}");
        assert!(!listed(&d, "pending", "venues:ref-labs.near"), "{d}");
    }
    assert_eq!(eff_row(&c, "ref-labs.near"), Value::Null);
    assert_eq!(eff_row(&c, DCL)["enabled"], true);
}

/// Fix-only re-check N2: the sync's overlap rule counts only rows the table can hold. An entry that
/// is never dispatchable (a label family on a top-level id) applies but never blocks a newcomer one
/// label under it, live or de-listed (its recovery row).
#[test]
fn m2_a_never_dispatchable_entry_blocks_no_newcomer() {
    let tg = json!({"id": "tg", "idx": 0, "family": {"TokenCurve": "Npad"}});
    let pad = json!({"id": "pad.tg", "idx": 1, "family": "RheaClassic"});
    for delisted in [false, true] {
        let mut c = account_with(&[]);
        publish_applied(&mut c, 1, &json!({"venues": [tg]}), T0);
        assert_eq!(eff_row(&c, "tg"), Value::Null, "never dispatchable: not in the table");
        let mut at = T0 + 73 * H;
        if delisted {
            sync_at(&mut c, &cfg(2, json!({"venues": []}), json!([])), NEAR, at);
            at += H;
        }
        let v = if delisted { json!({"venues": [pad]}) } else { json!({"venues": [tg, pad]}) };
        sync_at(&mut c, &cfg(3, v.clone(), json!([])), NEAR, at);
        let d = synced();
        assert_eq!(refused(&d, "venues:pad.tg"), None, "de-listed {delisted}: {d}");
        // C70-22: applied at the sync that reads it
        assert!(listed(&d, "applied", "venues:pad.tg"), "{d}");
        assert_eq!(eff_row(&c, "pad.tg")["enabled"], true, "de-listed {delisted}");
    }
    // the other never-dispatchable class (the re-check's R5): a label family with a `token_rule` on a dotted id
    let f = json!({"id": "f.near", "idx": 0, "family": {"TokenCurve": "Npad"},
        "token_rule": {"under": [], "exact": ["t.near"]}});
    let x = json!({"id": "x.f.near", "idx": 1, "family": "RheaClassic"});
    for delisted in [false, true] {
        let mut c = account_with(&[]);
        publish_applied(&mut c, 1, &json!({"venues": [f]}), T0);
        assert!(listed(&synced(), "applied", "venues:f.near"), "{}", synced());
        let mut at = T0 + 73 * H;
        if delisted {
            sync_at(&mut c, &cfg(2, json!({"venues": []}), json!([])), NEAR, at);
            at += H;
        }
        let v = if delisted { json!({"venues": [x]}) } else { json!({"venues": [f, x]}) };
        sync_at(&mut c, &cfg(3, v, json!([])), NEAR, at);
        let d = synced();
        assert_eq!(refused(&d, "venues:x.f.near"), None, "ruled label entry, de-listed {delisted}: {d}");
        assert!(listed(&d, "applied", "venues:x.f.near"), "{d}");
        assert_eq!(eff_row(&c, "x.f.near")["enabled"], true, "de-listed {delisted}");
    }
    // the other way round: pad.tg applied first, then tg: never dispatchable, so it overlaps nothing
    let mut c = account_with(&[]);
    publish_applied(&mut c, 1, &json!({"venues": [pad]}), T0);
    sync_at(&mut c, &cfg(2, json!({"venues": [pad, tg]}), json!([])), NEAR, T0 + 73 * H);
    let d = synced();
    assert_eq!(refused(&d, "venues:tg"), None, "{d}");
    assert!(listed(&d, "applied", "venues:tg"), "{d}");
    assert_eq!(eff_row(&c, "pad.tg")["enabled"], true, "pad.tg stays");
}

// ======================= M3: the published fee recipient =======================

/// Review M3 (C-4, F-01): a published `fee.recipient` is refused alone (`unsupported`): never
/// pending, never applied, the rest of the section applies (a fee lowering); every fee transfer of
/// a settle still goes to STATE's recipient.
#[test]
fn m3_the_published_fee_recipient_is_refused() {
    let mut c = account_with(&[]);
    let f = json!({"fee": {"recipient": "vault.near", "fee_bps": 50}});
    for at in [T0, T0 + 72 * H] {
        sync_at(&mut c, &cfg(1, f.clone(), json!([])), NEAR, at);
        let d = synced();
        assert_eq!(refused(&d, "fee:recipient").as_deref(), Some("unsupported"), "{d}");
        assert!(!listed(&d, "pending", "fee:recipient") && !listed(&d, "applied", "fee:recipient"), "{d}");
        assert!(c.get_platform_state().pending.iter().all(|p| p.item != "fee:recipient"));
    }
    assert_eq!(c.get_platform_state().fee_bps, 50, "the fee lowering in the same section applied");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 73 * H);
    exec(&mut c, sell(NEAR), "s1", 2 * NEAR);
    let (m, v) = scheduled();
    cb(ok_str(10u128.pow(30)), 10 * NEAR, T0 + 73 * H + 1);
    deliver(&mut c, &m, &v);
    let paid = transfers();
    assert!(paid.iter().all(|(to, _)| to != "vault.near"), "{paid:?}");
    assert_eq!(fee_paid(), crate::policy::bps(NEAR, 50), "STATE's recipient, the applied fee");
}

// ======================= m1: on_nearrr_before's own gas =======================

/// Review m1 (E-2): `on_nearrr_before` burnt 5.65 of its own 8 TGas with the config at its ceiling.
/// Its own budget is 18 TGas (12 at WP5 5e; 2x its 8.535 TGas max-input worst, CTO 25 Nov 13:38Z); with
/// on_nearrr_tax's own 17 (9 at W12) a Nearrr buy declares 235 TGas (the clients send 235,
/// packages/trade/src/venues/pads.ts; 221 before), 234 is refused.
#[test]
fn m1_nearrr_before_has_12_tgas_of_its_own() {
    use crate::venues::factory::*;
    assert_eq!(GAS_CB_NEARRR_BEFORE, 18 + GAS_NEARRR_BUY + GAS_BALANCE_VIEW + GAS_CB_NEARRR_SETTLED);
    assert_eq!(GAS_TAX_VIEW + GAS_CB_NEARRR - crate::GAS_CALLBACK, 235);
    for (g, want) in [(234, "E_GAS"), (235, "ok")] {
        let mut c = account_with(&[(NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]);
        let mut t = nearrr_buy();
        t.gas = U64(g * TGAS);
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        assert_eq!(outcome(|| exec(&mut c, vec![Op::CurveBuy(t)], "nb", 2 * NEAR)), want, "{g} TGas");
    }
}

// ======================= m3: on_chain_start fails closed =======================

/// Review m3 (B-3, the probe `rev_b1`): `on_chain_start` whose frozen rows don't resolve leg 1 (or
/// leg 2) refuses the Chain cleanly (`send_refused`, a failed swap), as `on_chain_mid` does; it
/// never sends leg 1 unchecked. The code never writes such rows; this is the fail-closed rule.
#[test]
fn m3_on_chain_start_refuses_legs_its_rows_dont_resolve() {
    // rows: none; none with leg 1's venue off; leg 1 only; leg 2 only (fix-pass mutant F17)
    for (rows, rhea_off) in [
        (json!([]), false),
        (json!([]), true),
        (json!([{"id": RHEA, "family": "RheaClassic"}]), false),
        (json!([{"id": DCL, "family": "RheaDcl"}]), false),
    ] {
        let mut c = account_with(&[]);
        let mut start = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "b1");
        start["st"]["venues"] = rows.clone();
        if rhea_off {
            restrict(0, VF_ENABLED);
        }
        cb(ok_str(7), 10 * NEAR, T0 + 2);
        deliver(&mut c, "on_chain_start", &start);
        assert!(!sent("wrap.near", Some("ft_transfer_call")), "leg 1 not sent: {rows}");
        assert_eq!(settled_used().as_deref(), Some("0"));
        assert_eq!(send_refused()[0]["step"], "on_chain_start", "{rows}");
        assert!(c.get_q_lock(a(Q)).is_none());
    }
}

/// Review m3 (the fix-only re-check's mutant R1): a Chain whose leg 2 funds a 1Click quote has no
/// leg-2 venue: `on_chain_start` re-checks leg 1 only and sends it.
#[test]
fn m3_on_chain_start_never_checks_a_1click_leg_2() {
    let mut c = account_with(&[]);
    let mut start = dispatch_chain_buy(&mut c, chain_buy(RHEA, DCL), "b1");
    start["st"]["chain"]["leg2"] = json!({"IntentsFund": {"signed_quote": "{}", "signature": "x"}});
    cb(ok_str(7), 10 * NEAR, T0 + 2);
    deliver(&mut c, "on_chain_start", &start);
    assert!(send_refused().is_empty());
    assert!(sent("wrap.near", Some("ft_transfer_call")), "leg 1 sent");
}

// ======================= m4: the review's surviving mutants =======================

/// A8, A9 (and m3): a gated Chain ORDER fired from `execute_order` with overlay legs runs through
/// `on_tax_gate_chain` and the four Chain steps to `route_done`, the legs' rows riding in
/// `on_tax_gate_chain` and in `on_chain_start`. (The other gated-Chain tests hand-build the gate's
/// arguments.)
#[test]
fn m4_a_gated_chain_order_with_overlay_legs_runs_to_route_done() {
    let (r2, d2) = ("rhea2.near", "dcl2.near");
    let mut c = account_with(&[]);
    overlay_of(r2, 0, DexKind::RheaClassic);
    overlay_of(d2, 1, DexKind::RheaDcl);
    let via = json!({"q": Q, "leg1_dex": r2, "leg2_dex": d2, "min_mid": "100", "max_mid": "110"});
    input_ctx(&json!({"via": via}), T0 + 1);
    let id = c
        .place_order(
            a("wrap.near"),
            a(TAXED),
            U128(NEAR),
            U128(1_000),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(r2), a(d2)],
        )
        .0;
    let mut ch = chain_buy(r2, d2);
    if let chain::ChainLeg::FtTransferCall { msg, gas, .. } = &mut ch.leg2 {
        *msg = dcl_msg(&format!("{Q}|{TAXED}|2000"), TAXED, 2_000);
        *gas = U64(60 * TGAS);
    }
    if let chain::ChainLeg::FtTransferCall { gas, .. } = &mut ch.leg1 {
        *gas = U64(60 * TGAS);
    }
    ch.min_final = U128(1_000);
    // 8 + 2 deposits x 15 + legs 60 + 60 + CHAIN_OVERHEAD 86 + 5 + GAS_CALLBACK 22 + 5 + the gate 34 + GAS_OVERHEAD 28 =
    // 338 (329 at 19), past 300 on 1.7.0: the executor's attach, under the 1,000 TGas transaction
    ctx_pk_gas(me().as_str(), Some(auto_pk()), 0, T0 + 2, crate::tests::MOCK_PREPAID_TGAS);
    c.execute_order(
        U64(id),
        crate::tests::out_regs(
            &c,
            Some(id),
            vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))],
        ),
        None,
        crate::tests::rev(U64(id)),
    );
    let rows = json!([{"id": r2, "family": "RheaClassic"}, {"id": d2, "family": "RheaDcl"}]);
    let (mut m, mut v) = scheduled();
    if m == "on_dcl_storage_checked" {
        cb(PromiseResult::Successful(br#"{"total":"1"}"#.to_vec()), 10 * NEAR, T0 + 2);
        deliver(&mut c, &m, &v);
        (m, v) = scheduled();
    }
    assert_eq!((m.as_str(), &v["venues"]), ("on_tax_gate_chain", &rows));
    // the tax view's receipt failed = an untaxed token (R2-06): the gate passes
    cb(PromiseResult::Failed, 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    // v1.7 (WP3): the gate dispatches the lean Chain: one measuring callback, then the settle
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), &v["st"]["venues"]), ("on_chain_measured", &rows));
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(me())
            .predecessor_account_id(me())
            .signer_account_id(me())
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0 + 10)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(crate::tests::MOCK_PREPAID_TGAS))
            .build(),
        near_sdk::test_vm_config(),
        near_sdk::RuntimeFeesConfig::test(),
        Default::default(),
        vec![ok_str(7), ok_str(NEAR), ok_str(112)]
    );
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    assert_eq!(m, "on_chain_settled");
    cb(ok_str(105), 10 * NEAR, T0 + 11);
    deliver(&mut c, &m, &v);
    assert!(send_refused().is_empty());
    assert_eq!(events("route_done").len(), 1);
    assert!(c.get_order(U64(id)).is_none(), "filled");
}

/// B8: a Kelytra ORDER whose exchange is switched off before its deposit: refused, and the order
/// reopens (still stored, not pending), never consumed.
#[test]
fn m4_a_refused_kelytra_deposit_reopens_the_order() {
    let mut c = account_with(&[(KELYTRA, DexKind::Kelytra)]);
    let token = format!("t0.{KELYTRA}");
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    let id = c
        .place_order(
            a("wrap.near"),
            a(&token),
            U128(NEAR / 10),
            U128(1_000),
            "{}".into(),
            U64(T0 + DAY),
            vec![a(KELYTRA)],
        )
        .0;
    let mut t = curve(KELYTRA, Some("0"), NEAR / 10, 1_000, crate::venues::kelytra::SETUP_GAS);
    t.setup = true;
    // with its output's StorageDeposit (out_regs) the setup fire needs 314, past 300 on 1.7.0: the executor's attach
    ctx_pk_gas(me().as_str(), Some(auto_pk()), 0, T0 + 2, crate::tests::MOCK_PREPAID_TGAS);
    c.execute_order(
        U64(id),
        crate::tests::out_regs(&c, Some(id), vec![Op::CurveBuy(t)]),
        None,
        crate::tests::rev(U64(id)),
    );
    let (m, v) = scheduled();
    assert_eq!(m, "on_kelytra_registered");
    restrict(3, VF_ENABLED);
    cb(PromiseResult::Successful(vec![]), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    assert_eq!(send_refused()[0]["venue"], KELYTRA);
    let o = c.get_order(U64(id)).expect("the order is still stored");
    assert!(!o.pending, "reopened");
}

/// C6, C7 and n3: an IntentsSell route's `sf` record goes with the route on a refund pull and on
/// the expiry sweep.
#[test]
fn m4_the_sell_fee_record_goes_with_a_refunded_or_expired_route() {
    let sf = || env::storage_read(&[b"sf".as_slice(), b"is1"].concat());
    for refund in [true, false] {
        let mut c = account_with(&[]);
        set_fee(50);
        let st = json!({
            "settle": {"client_order_id": "is1", "amount": "1000", "counted": "0", "fee": "0",
                "day_start": D0.to_string(), "proof": "token", "fee_bps": 50},
            "chain": {"leg1": {"FtTransferCall": {"token": MEME, "receiver_id": DCL, "amount": "1000",
                    "msg": dcl_msg(&format!("{MEME}|{Q}|2000"), Q, 100), "gas": (80 * TGAS).to_string()}},
                "leg2": {"IntentsFund": {"signed_quote": "{}", "signature": "x"}},
                "q": Q, "min_mid": "100", "max_mid": "110", "min_final": "50"},
            "rid": "is1", "credited": "105", "used1": "1000"});
        let quote = json!({"deposit_address": "addr1", "deadline_ns": T0 + DAY, "amount": "105",
            "min_amount_out": NEAR.to_string(), "amount_out": NEAR.to_string(), "slippage_bps": 100});
        cb(ok_str(105), 10 * NEAR, T0 + 2);
        deliver(&mut c, "on_chain_funded", &json!({"st": st, "quote": quote}));
        assert!(sf().is_some(), "the route's fee is stored");
        let r = c.get_route("is1".into()).unwrap();
        if refund {
            // past the quote deadline, nothing delivered: the funded Q is pulled back
            ctx(me().as_str(), 0, 10 * NEAR, T0 + DAY + 1);
            let pull = crate::chain::exec::IntentsPull { token: r.origin.clone(), amount: U128(105) };
            c.execute_order(
                r.cont_id,
                crate::tests::out_regs(&c, Some((r.cont_id).0), vec![Op::IntentsPull(pull)]),
                None,
                crate::tests::rev(r.cont_id),
            );
            let (m, v) = scheduled();
            assert_eq!(m, "on_cont_refund_check");
            cb(ok_str(0), 10 * NEAR, T0 + DAY + 2);
            deliver(&mut c, &m, &v);
            let (m, v) = scheduled();
            assert_eq!(m, "on_cont_pulled");
            cb(ok_str(105), 10 * NEAR, T0 + DAY + 3);
            deliver(&mut c, &m, &v);
            assert_eq!(c.get_route("is1".into()).unwrap().state, crate::chain::RouteState::Refunded);
        } else {
            ctx(me().as_str(), 0, 10 * NEAR, T0 + 30 * DAY);
            crate::chain::store::expire_routes(&a("fees.near"), 32, 0);
            assert_eq!(c.get_route("is1".into()).unwrap().state, crate::chain::RouteState::Expired);
        }
        assert!(sf().is_none(), "refund {refund}: the record goes with the route");
    }
}

/// D14: an overlay Kelytra and an overlay Nearrr entry at overlay idx 0 (venue index 32, the
/// first overlay index) are named by id in their callbacks and complete (an index into the base
/// table would be E_STATE there).
#[test]
fn m4_overlay_kelytra_and_nearrr_at_idx_0_are_named_by_id() {
    let mut c = account_with(&[]);
    overlay_of(KELYTRA, 0, DexKind::Kelytra);
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(
        &mut c,
        vec![Op::CurveBuy(curve(KELYTRA, Some("0"), NEAR / 10, 1_000, crate::tests::KEL_BUY_TGAS))],
        "kb",
        2 * NEAR,
    );
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), &v["k"]["ex"]), ("on_kelytra_deposited", &json!(KELYTRA)));
    cb(ok_str(NEAR / 10), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    assert!(sent(KELYTRA, Some("swap_curve")));
    let (m, v) = scheduled();
    let out = br#"{"amount_in":"100000000000000000000000","amount_out":"5000"}"#.to_vec();
    cb(PromiseResult::Successful(out), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    cb(PromiseResult::Successful(b"true".to_vec()), 10 * NEAR, T0 + 4);
    deliver(&mut c, &m, &v);
    assert_eq!(settled_used().as_deref(), Some((NEAR / 10).to_string().as_str()));
    let mut c = account_with(&[]);
    overlay_of(NEARRR, 0, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr));
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
    exec(&mut c, vec![Op::CurveBuy(nearrr_buy())], "nb", 2 * NEAR);
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), &v["factory"]), ("on_nearrr_tax", &json!(NEARRR)));
    cb(PromiseResult::Successful(br#"{"mode":"Standard","buy_tax_bps":0}"#.to_vec()), 10 * NEAR, T0 + 2);
    deliver(&mut c, &m, &v);
    let (m, v) = scheduled();
    cb(ok_str(0), 10 * NEAR, T0 + 3);
    deliver(&mut c, &m, &v);
    assert!(sent(NEARRR, Some("buy")));
}

/// An Aidols-family overlay entry quoted in Q: a raw-msg buy (`aidols::msg`) paid in Q.
fn pad_buy_leg(amount: u128) -> chain::ChainLeg {
    chain::ChainLeg::FtTransferCall {
        token: a(Q),
        receiver_id: a(PAD),
        amount: U128(amount),
        msg: crate::venues::aidols::msg(Some(&a("tok.pad.near")), 50),
        gas: U64(80 * TGAS),
    }
}

/// D16, as v1.7 WP1 (A-01) leaves it: a Chain whose leg 2 is a raw-msg transfer to an overlay Aidols
/// entry is refused whatever the entry's quote (a curve takes only the typed ops, whose Aidols-family
/// buy is a payable leg 2, refused since V16-04: the client never builds that Chain).
#[test]
fn m4_a_chain_raw_msg_leg_reads_the_entry_quote() {
    for (quote, want) in [(Some(Q), "E_RAW_TRANSFER"), (None, "E_RAW_TRANSFER")] {
        let mut c = account_with(&[]);
        overlay(PAD, 3, |s| {
            *s = VenueSpec::default_for(DexKind::AidolsCurve(crate::venues::AidolsPad::Near), Some(3));
            s.quote = quote.map(a);
        });
        let mut ch = chain_buy(RHEA, DCL);
        ch.leg2 = pad_buy_leg(0);
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let out = outcome(|| {
            exec(
                &mut c,
                vec![Op::NearDeposit { amount: U128(NEAR) }, Op::Chain(Box::new(ch))],
                "q1",
                2 * NEAR,
            )
        });
        assert_eq!(out, want, "quote {quote:?}");
    }
}

/// D28: a continuation's swap on an overlay Aidols entry plans with the entry's quote: a typed buy
/// paid in Q is sent there (v1.7 WP1, A-01: the raw-msg form is refused).
#[test]
fn m4_a_continuation_swap_reads_the_entry_quote() {
    let mut c = account_with(&[]);
    pad_overlay(3, Q);
    let cid = funded_buy_route_on("co1", &[PAD]);
    // the route's continuation buys the pad's token (funded_buy_route_on's token_out is OUT)
    let mut r = c.get_route("co1".into()).unwrap();
    r.cont.as_mut().unwrap().token_out = a("tok.pad.near");
    crate::chain::save_route("co1", &r).unwrap();
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 30);
    let pull = Op::IntentsPull(crate::chain::exec::IntentsPull { token: a(Q), amount: U128(1_000) });
    let raw = match pad_buy_leg(1_000) {
        chain::ChainLeg::FtTransferCall { token, receiver_id, amount, msg, gas } => {
            Op::FtTransferCall { token, receiver_id, amount, msg, gas }
        }
        _ => unreachable!(),
    };
    assert_eq!(
        outcome(|| c.execute_order(
            U64(cid),
            crate::tests::out_regs(&c, Some(cid), vec![pull.clone(), raw]),
            None,
            crate::tests::rev(U64(cid))
        )),
        "E_RAW_TRANSFER"
    );
    let typed = Op::CurveBuy(crate::venues::CurveTrade {
        venue: a(PAD),
        market: Some("tok.pad.near".into()),
        quote: Some(a(Q)),
        amount: U128(1_000),
        min_out: U128(50),
        max_out: None,
        gas: U64(80 * TGAS),
        setup: false,
    });
    ctx(me().as_str(), 0, 10 * NEAR, T0 + 30);
    assert_eq!(
        outcome(|| c.execute_order(
            U64(cid),
            crate::tests::out_regs(&c, Some(cid), vec![pull, typed]),
            None,
            crate::tests::rev(U64(cid))
        )),
        "ok"
    );
    let (m, v) = scheduled();
    assert_eq!((m.as_str(), &v["venue"]["quote"]), ("on_cont_pulled", &json!(Q)));
}

/// D17: a dragonpad claim on an overlay dragonpad entry with a `token_rule`: a token the rule
/// admits is claimed, the compiled "one label under the pad" refused.
#[test]
fn m4_a_dragonpad_claim_reads_the_token_rule() {
    use crate::venues::{ClaimAction, CurveClaim, FactoryPad};
    let mut c = account_with(&[]);
    overlay("dragon2.near", 4, |s| {
        *s = VenueSpec::default_for(DexKind::FactoryCurve(FactoryPad::Dragonpad), Some(4));
        s.token_rule = Some(rule(&[], &["dt.near"]));
    });
    for (m, want) in [("dt.near", "ok"), ("t.dragon2.near", "E_CURVE_MARKET")] {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let claim = vec![Op::CurveClaim(CurveClaim {
            venue: a("dragon2.near"),
            action: ClaimAction::DragonpadClaim,
            market: Some(m.into()),
            token: None,
            amount: None,
        })];
        assert_eq!(outcome(|| exec(&mut c, claim, &format!("d{m}"), 2 * NEAR)), want, "{m}");
    }
}

/// D18: `config_synced.venues_off` pairs rows by id: an entry that appears in the same sync ahead
/// of a switched-off one (rows are ordered by id) doesn't hide the switch-off. C70-22: a.near
/// applies at the sync that reads it, so it is published in the same read as b.near's switch-off.
#[test]
fn m4_venues_off_pairs_rows_by_id() {
    let mut c = account_with(&[]);
    let b = json!({"id": "b.near", "idx": 0, "family": "RheaClassic"});
    publish_applied(&mut c, 1, &json!({"venues": [b]}), T0);
    let both = json!({"venues": [b, {"id": "a.near", "idx": 1, "family": "RheaClassic"}]});
    let off = json!([{"at": "2", "venues": {"id": "b.near", "enabled": false}}]);
    sync_at(&mut c, &cfg(2, both, off), NEAR, T0 + 73 * H);
    let d = synced();
    assert!(listed(&d, "applied", "venues:a.near"), "{d}");
    assert!(listed(&d, "venues_off", "b.near:enabled"), "{d}");
}

/// D22, D24: `place_order` judges an overlay curve or Shards venue as a base one: an order on an
/// overlay meme.cooking entry is refused (never an order venue); an order on a token of an overlay
/// token-held curve or of an overlay Shards factory is accepted.
#[test]
fn m4_place_order_reads_overlay_curve_and_shards_rows() {
    use crate::venues::{FactoryPad, TokenPad};
    let mut c = account_with(&[]);
    overlay_of("meme2.near", 0, DexKind::FactoryCurve(FactoryPad::MemeCooking));
    overlay_of("umbra2.near", 1, DexKind::TokenCurve(TokenPad::Umbra));
    overlay_of(v170_frozen::SHARDS_F, 2, DexKind::ShardsToken);
    for (tout, dex, want) in [
        ("1.meme2.near", "meme2.near", "E_BAD_DEX"),
        ("apple.umbra2.near", "apple.umbra2.near", "ok"),
        (v170_frozen::SHARDS_T, v170_frozen::SHARDS_T, "ok"),
    ] {
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let out = outcome(|| {
            c.place_order(
                a("wrap.near"),
                a(tout),
                U128(NEAR),
                U128(5),
                "{}".into(),
                U64(T0 + DAY),
                vec![a(dex)],
            );
        });
        assert_eq!(out, want, "{dex}");
    }
}

/// D23: V16-10 at placement reads the overlay rows: a Chain order with an overlay Kelytra or Nearrr
/// leg is refused (E_CHAIN_LEG), never stored.
#[test]
fn m4_a_chain_order_with_an_overlay_callback_chain_leg_is_refused() {
    for (leg2, family) in
        [(KELYTRA, DexKind::Kelytra), (NEARRR, DexKind::FactoryCurve(crate::venues::FactoryPad::Nearrr))]
    {
        let mut c = account_with(&[]);
        overlay_of(leg2, 4, family);
        let via = json!({"q": Q, "leg1_dex": RHEA, "leg2_dex": leg2, "min_mid": "100", "max_mid": "110"});
        input_ctx(&json!({"via": via}), T0 + 1);
        let out = outcome(|| {
            c.place_order(
                a("wrap.near"),
                a(OUT),
                U128(NEAR),
                U128(50),
                "{}".into(),
                U64(T0 + DAY),
                vec![a(RHEA), a(leg2)],
            );
        });
        assert_eq!(out, "E_CHAIN_LEG", "{leg2}");
    }
}
