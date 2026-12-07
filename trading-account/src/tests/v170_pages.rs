//! v1.7.0 config pages (C70-77) and index generations (C70-44): docs/contracts/ta-170-config-pages.md §7.1 red
//! rows R2, R3, R6, R10, R14. Each test reads the account through the views and records only; the reads it
//! syncs come from the adapter helpers at the bottom (the one place the factory's read shape is written).
use super::v170_config::{
    allocated, as_owner, cfg, cfg_gen, cfg_read, events, key, refused, sync_at, sync_pages, synced,
    with_records,
};
use super::*;
use crate::platform::controls::OverrideState;
use crate::platform::model::*;
use crate::platform::parse;
use crate::platform::records::*;
use crate::platform::{self};
use near_sdk::serde_json::{self, json, Value};

const H: u64 = 3_600 * 1_000_000_000;
const DEP: u128 = NEAR;
const MANAGER: &str = crate::intents::ONECLICK_MANAGER_KEY;

fn ov(id: &str, idx: u8) -> Value {
    json!({"id": id, "idx": idx, "family": "RheaClassic"})
}

fn venue_index(c: &TradingAccount, id: &str) -> Option<u16> {
    c.get_venues().into_iter().find(|v| v.id.as_str() == id).map(|v| v.index)
}

fn features_off(c: &TradingAccount) -> Vec<String> {
    c.get_platform_state().restrictions.features_off
}

/// R2: a read carrying more than today's 16 KiB (a page past its own bound) and one restriction. The restriction
/// applies; the page over its bound is unread by name (`too_large`); the other pages apply.
#[test]
fn c77_read_over_16k_applies_restrictions() {
    let mut c = new_account();
    allocated();
    let fat = "a".repeat(16 * 1_024);
    let s = json!({
        "taxed": [{"suffix": format!("{fat}.near"), "kind": "Nearly", "view_gas_tgas": 10}],
        "limits": {"max_open_orders": "100"},
    });
    let r = json!([{"at": "1", "features": {"bit": 2, "on": false}}]);
    let raw = cfg(1, s, r);
    assert!(raw.len() > 16 * 1_024, "{}", raw.len());
    sync_at(&mut c, &raw, DEP, T0);
    assert!(
        features_off(&c).contains(&"RELAYER_BUYS".to_string()),
        "the restriction applied: {:?}",
        get_logs()
    );
    let d = synced();
    assert_eq!(refused(&d, "taxed").as_deref(), Some("too_large"), "{d}");
    assert_eq!(c.get_limits()[L_MAX_OPEN_ORDERS].value.0, 100, "the other pages apply");
}

/// R3: the 49th overlay entry applies (today `too_many` at the 49th, MAX_VENUE_ITEMS 48).
#[test]
fn c44_49th_venue_entry_applies() {
    let mut c = new_account();
    allocated();
    let items: Vec<Value> = (0..49u8).map(|i| ov(&format!("pool{i}.near"), i)).collect();
    sync_at(&mut c, &cfg(1, json!({"venues": items}), json!([])), 10 * DEP, T0);
    let d = synced();
    assert_eq!(refused(&d, "venues:pool48.near"), None, "{d}");
    assert_eq!(venue_index(&c, "pool48.near"), Some(32 + 48), "{d}");
    let n = c.get_venues().into_iter().filter(|v| v.index >= 32).count();
    assert_eq!(n, 49);
}

/// R6: a restrictions-only read leaves every page unread: an applied overlay venue, a carried relayer consent, a
/// pending fee raise and an accepted `oneclick` slot stay byte-identical; the restriction applies.
#[test]
fn c77_restrictions_only_read_keeps_unread() {
    let mut c = new_account();
    allocated();
    let oc = json!({"keys": [{"idx": 0, "key": MANAGER}, {"idx": 1, "key": key(7)}],
                    "max_slippage_bps": 150, "max_loss_bps": 100});
    let s = json!({"venues": [ov("pool.near", 0)], "oneclick": oc});
    // the owner's accept of the published `oneclick` (its hash = the page text's sha256)
    sync_ctx_owner_consent(page_code_of("oneclick"), &page_hash(&s, "oneclick"));
    sync_at(&mut c, &cfg(1, s.clone(), json!([])), DEP, T0);
    assert_eq!(c.get_platform_state().oneclick.keys.len(), 2, "the accepted slot: {:?}", get_logs());
    assert_eq!(venue_index(&c, "pool.near"), Some(32));
    // a carried relayer consent, and a fee raise pending (the applied fee lowered, the raise waiting)
    with_records(|r| {
        r.oa.items.push(Consent {
            section: page_code_of("relayer"),
            hash: [7; 32],
            explicit: false,
            clear_oneclick: false,
        });
        r.pc.as_mut().unwrap().fee_bps = 50;
        let k = ItemKey::new(S_FEE, FEE_BPS, "");
        let h = crate::platform::machine::hash_val(&Val::Num(100));
        r.pq.items.push(Pending { key: k, hash: h, eta: T0 + 30 * 24 * H });
    });
    let before = platform::load();
    let r = json!([{"at": "2", "features": {"bit": 2, "on": false}}]);
    sync_restrict_only(&mut c, 2, r, 0, T0 + 1);
    let after = platform::load();
    let pc = |r: &Records| r.pc.clone().unwrap();
    let x = |r: &Records| pc(r).atoms.into_iter().find(|(k, _)| k.key == "pool.near");
    assert_eq!(x(&after), x(&before), "the overlay venue stays applied");
    assert_eq!(after.oa, before.oa, "the consent stays");
    assert_eq!(after.pq, before.pq, "the pending item stays");
    assert_eq!(pc(&after).oneclick, pc(&before).oneclick, "the accepted slot stays");
    assert_eq!(pc(&after).fee_bps, 50);
    assert!(
        features_off(&c).contains(&"RELAYER_BUYS".to_string()),
        "the restriction applied: {:?}",
        get_logs()
    );
    assert_eq!(venue_index(&c, "pool.near"), Some(32));
}

/// R10: a new generation renumbers the overlay index. X at 5 with the owner's switch-off, Y at 9 with the owner's
/// allow bound to the restriction it answered; generation 2 puts X at 0, Y at 5 and a new Z at 9. X stays off for
/// the owner at 0, Y's allow moves to 5 with its bound, Z gets no override; `px` reads the new indices.
#[test]
fn c44_gen_rebase_moves_overrides() {
    let mut c = new_account();
    allocated();
    let (x, y, z) = ("xpool.near", "ypool.near", "zpool.near");
    let g1 = json!({"venues": [ov(x, 5), ov(y, 9)]});
    let off_y = json!([{"at": "2", "venues": {"id": y, "enabled": false}}]);
    sync_at(&mut c, &cfg(1, g1.clone(), json!([])), DEP, T0);
    sync_at(&mut c, &cfg(2, g1, off_y.clone()), DEP, T0 + 1);
    assert_eq!(
        (venue_index(&c, x), c.get_platform_state().restrictions.venues_off),
        (Some(37), vec!["41:enabled".to_string()])
    );
    as_owner(T0 + 2);
    c.owner_venue_override(a(y), OverrideState::Enabled, Some(U64(2)));
    as_owner(T0 + 3);
    c.owner_venue_override(a(x), OverrideState::Disabled, None);
    let g2 = json!({"venues": [ov(x, 0), ov(y, 5), ov(z, 9)]});
    sync_at(&mut c, &cfg_gen(3, g2, off_y, 2), DEP, T0 + 4);
    assert_eq!(
        (venue_index(&c, x), venue_index(&c, y), venue_index(&c, z)),
        (None, Some(37), Some(41)),
        "X off for the owner (not listed by get_venues), Y at 5, Z at 9: {:?}",
        get_logs()
    );
    let st = c.get_platform_state();
    let ovr: Vec<(String, String, Option<U64>)> =
        st.overrides.iter().map(|o| (o.target.clone(), o.state.clone(), o.bound_seq)).collect();
    assert_eq!(
        ovr,
        vec![
            ("venue:32".to_string(), "owner_off".to_string(), None),
            ("venue:37".to_string(), "owner_on".to_string(), Some(U64(2))),
        ]
    );
    assert_eq!(st.restrictions.venues_off, vec!["37:enabled".to_string()]);
    let rows: Vec<(String, u16, bool)> = c
        .get_effective_venues()
        .into_iter()
        .filter(|v| v.index >= 32)
        .map(|v| (v.id.to_string(), v.index, v.enabled))
        .collect();
    assert_eq!(
        rows,
        vec![(x.to_string(), 32, false), (y.to_string(), 37, true), (z.to_string(), 41, true)],
        "{:?}",
        events("config_synced")
    );
}

/// R14 (F15): the veto set is bounded by the page registry: 32 base patches + 224 overlay venues, 16 taxed x 4
/// kinds, the 15 limits, the 8 feature bits, 2 fee settings + 4 fee keys, 223 relayer additions, 16 co-signer
/// keys + 2 co-signer settings (590).
#[test]
fn veto_set_bounded_by_the_page_registry() {
    let registry = BASE_SLOTS
        + OVERLAY_SLOTS
        + MAX_TAXED * 4
        + N_LIMITS
        + FEATURES.len()
        + 2
        + MAX_FEE_KEYS
        + 223
        + MAX_COSIGN_KEYS
        + 2;
    assert_eq!(registry, 590);
    assert!(MAX_VETOES >= registry, "{MAX_VETOES} < {registry}");
}

// ======================= guard rows (§7.2) =======================

/// V2 (mutant M14): the read bound is R + n x P + the envelope, on the serialized form. A read at the ceilings
/// (each page's escaped, quoted string at P, the restriction set at R) is parsed and its restriction applies;
/// padded to the bound it is still parsed; one byte more is `too_large` and nothing is written.
#[test]
fn c77_total_bound_is_r_plus_pages() {
    let mut c = new_account();
    allocated();
    let names = ["taxed", "limits", "features"];
    let asked = names.iter().fold(0u32, |m, n| m | 1 << page_code(n).unwrap());
    // `{"x":"aa..."}`: its 4 quotes are escaped in the read, so the string is 14 B longer than the a's
    let text = format!("{{\"x\":\"{}\"}}", "a".repeat(parse::MAX_PAGE_BYTES - 14));
    assert_eq!(serde_json::to_string(&text).unwrap().len(), parse::MAX_PAGE_BYTES);
    let pages: serde_json::Map<String, Value> =
        names.iter().map(|n| (n.to_string(), Value::String(text.clone()))).collect();
    // one restriction and an element of no known section padding the set to R
    let r = |pad: usize| json!([{"at": "1", "features": {"bit": 2, "on": false}}, {"at": "1", "pad": "p".repeat(pad)}]);
    let restrict = r(parse::MAX_RESTRICT_BYTES - r(0).to_string().len());
    assert_eq!(restrict.to_string().len(), parse::MAX_RESTRICT_BYTES);
    let raw = json!({"seq": "1", "restrict": restrict, "pages": pages}).to_string().into_bytes();
    // the read the factory can send at the ceilings (every page at P, R) is parsed: never `too_large`
    sync_pages(&mut c, &raw, asked, DEP, T0);
    assert!(
        events("config_sync_refused").is_empty(),
        "a read of {} B at R + n x P: {:?}",
        raw.len(),
        get_logs()
    );
    assert!(features_off(&c).contains(&"RELAYER_BUYS".to_string()), "parsed: the restriction applied");
    // padded to the bound + 1: refused whole, nothing written; at the bound: parsed
    let max = parse::max_read_bytes(names.len());
    let mut padded = raw.clone();
    padded.resize(max + 1, b' ');
    let before = platform::load();
    sync_pages(&mut c, &padded, asked, DEP, T0 + 1);
    let refused_whole = |w: &str| events("config_sync_refused").iter().any(|d| d["reason"] == w);
    assert!(refused_whole("too_large"), "{:?}", get_logs());
    assert_eq!(platform::load(), before, "nothing written");
    padded.pop();
    sync_pages(&mut c, &padded, asked, DEP, T0 + 2);
    assert!(events("config_sync_refused").is_empty(), "at the bound: {:?}", get_logs());
}

/// V4, W2c (CTO rulings 24 Nov 20:27Z, 21:14Z): a new generation read in part lands the pages read: the read carries
/// `venues:0` and `venues:1` at generation 2, not `venues:2..7`. xpool (listed at generation 0) moves to its new index,
/// ypool is listed, the transition stays in flight for the 6 pages not read, the restriction applies. Before (to
/// 8e2c2145a) the family stayed unread (`gen_partial`) until one read carried every page.
#[test]
fn c44_new_generation_read_in_part_lands_the_pages_read() {
    let mut c = new_account();
    allocated();
    sync_at(&mut c, &cfg(1, json!({"venues": [ov("xpool.near", 5)]}), json!([])), DEP, T0);
    assert_eq!(venue_index(&c, "xpool.near"), Some(37));
    let g2 = json!({"venues": [ov("xpool.near", 0), ov("ypool.near", 30)]});
    let asked = ALL_PAGES & !OVERLAY_PAGES | (0b11 << PG_OVERLAY);
    let r = json!([{"at": "2", "features": {"bit": 2, "on": false}}]);
    sync_pages(&mut c, &cfg_read(2, &g2, r, 2, asked), asked, DEP, T0 + 1);
    let d = synced();
    assert_eq!((refused(&d, "venues:0"), refused(&d, "venues:1")), (None, None), "{d}");
    assert_eq!(
        (venue_index(&c, "xpool.near"), venue_index(&c, "ypool.near")),
        (Some(32), Some(62)),
        "xpool moved, ypool listed"
    );
    let st = c.get_platform_state();
    assert_eq!(st.venue_gen, 2);
    assert_eq!(st.pages[1].read.0, 2, "venues:0 read at seq 2");
    let t: Option<Vt> = platform::read(K_VT).unwrap();
    assert_eq!(t.map(|t| (t.from, t.landed)), Some((0, 0b11)), "in flight from generation 0, 2 pages landed");
    assert!(features_off(&c).contains(&"RELAYER_BUYS".to_string()), "the restriction applied");
}

/// C70-44 §3.4: the dispatch table's sorted lookup keeps exactly the rows the quadratic filter keeps (base rows
/// always; of two overlapping plannable rows only the older; an older generation's recovery row counts as older
/// than this generation's entries), on generated tables of base rows, overlay entries and recovery rows of both
/// generations. With no older-generation row the rule is the old one by index.
#[test]
fn table_lookup_equals_the_quadratic_filter() {
    use crate::platform::dispatch::{ids_overlap, overlay_plannable, table, DVenue};
    use crate::platform::effective::Effective;
    let ids = [
        "f1.near",
        "f2.near",
        "pool.near",
        "a.f1.near",
        "b.f1.near",
        "x.a.f1.near",
        "a.f2.near",
        "a.pool.near",
        "near",
        "c.near",
        "d.c.near",
    ];
    let fams = [
        DexKind::ShardsToken,
        DexKind::TokenCurve(crate::venues::TokenPad::Umbra),
        DexKind::RheaClassic,
        DexKind::Plach,
    ];
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let recipient = a("fees.near");
    let (mut older_rows, mut overlaps_seen) = (0, 0);
    for case in 0..400 {
        let mut pool = ids.to_vec();
        for i in (1..pool.len()).rev() {
            pool.swap(i, rnd(i + 1));
        }
        let nbase = rnd(4);
        let base: Vec<Dex> = pool[..nbase].iter().map(|id| Dex { id: a(id), kind: fams[rnd(4)] }).collect();
        let mut idxs: Vec<u8> = (0..40).collect();
        for i in (1..idxs.len()).rev() {
            idxs.swap(i, rnd(i + 1));
        }
        let mut pc = Pc::compiled(100);
        pc.venue_gen = 1;
        for (n, id) in pool[nbase..].iter().enumerate() {
            let (fam, idx) = (fams[rnd(4)], idxs[n]);
            let gone =
                |gen| Val::Gone(Box::new(GoneVenue { idx, gen, family: fam, quote: None, token_rule: None }));
            let v = match rnd(4) {
                0 | 1 => Val::Venue(Some(Box::new(VenueSpec::default_for(fam, Some(idx))))),
                2 => gone(1),
                _ => gone(if case % 2 == 0 { 0 } else { 1 }),
            };
            pc.atoms.push((ItemKey::new(S_VENUES, 0, id), v));
        }
        let e = Effective { pc, px: Px::empty(0), allocated: true, po: Po::default(), vt: None };
        let f = Facts { base: &base, creation_fee: 100, creation_recipient: &recipient };
        let rows: Vec<DVenue> = e
            .all_venues(&f)
            .into_iter()
            .map(|(id, index, spec)| DVenue { gone: false, id, index, spec })
            .collect();
        let plannable = |r: &DVenue| r.index < BASE_SLOTS || overlay_plannable(&r.id, &r.spec);
        let cand: Vec<&DVenue> = rows.iter().filter(|r| plannable(r)).collect();
        let overlaps = |x: &DVenue, y: &DVenue| ids_overlap((&x.id, x.spec.family), (&y.id, y.spec.family));
        let by = |older: &dyn Fn(&DVenue, &DVenue) -> bool| -> Vec<usize> {
            rows.iter()
                .filter(|r| {
                    r.index < BASE_SLOTS
                        || (plannable(r) && !cand.iter().any(|o| older(o, r) && overlaps(r, o)))
                })
                .map(|r| r.index)
                .collect()
        };
        let age = |r: &DVenue| ((BASE_SLOTS..VENUE_SLOTS).contains(&r.index), r.index);
        let want = by(&|o, r| age(o) < age(r));
        let got: Vec<usize> = table(&e, &f).iter().map(|r| r.index).collect();
        assert_eq!(got, want, "case {case}: {:?}", rows.iter().map(|r| (&r.id, r.index)).collect::<Vec<_>>());
        if rows.iter().any(|r| r.index >= VENUE_SLOTS) {
            older_rows += 1;
        } else {
            assert_eq!(want, by(&|o, r| o.index < r.index), "case {case}: the old rule by index");
        }
        overlaps_seen += (want.len() < rows.len()) as usize;
    }
    assert!(older_rows > 50 && overlaps_seen > 50, "the cases exercise both: {older_rows} {overlaps_seen}");
}

// ======================= the read adapter (the page shape, C70-77 §1.5) =======================

/// The restrictions read (`get_platform_pages({pages: []})`): `{seq, restrict, pages: {}}`.
fn sync_restrict_only(c: &mut TradingAccount, seq: u64, restrict: Value, deposit: u128, now: u64) {
    super::v170_config::sync_ctx(now);
    let raw = json!({"seq": seq.to_string(), "restrict": restrict, "pages": {}}).to_string();
    c.apply_platform_pages(raw.as_bytes(), 0, deposit);
}

/// The consent code of a page (`relayer`: its first page).
fn page_code_of(name: &str) -> u8 {
    page_code(if name == "relayer" { "relayer:0" } else { name }).unwrap()
}

/// The hash an owner accepts for page `name` of the read `cfg(_, sections, ..)`.
fn page_hash(sections: &Value, name: &str) -> [u8; 32] {
    super::v170_config::page_hash(sections, name)
}

/// An explicit consent stored as `owner_accept_config` stores it.
fn sync_ctx_owner_consent(page: u8, hash: &[u8; 32]) {
    super::v170_config::sync_ctx(T0);
    assert!(platform::store_consent(Consent {
        section: page,
        hash: *hash,
        explicit: true,
        clear_oneclick: false
    }));
}
