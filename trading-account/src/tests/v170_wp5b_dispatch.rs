//! TA 1.7.0 WP5b (card queue-contract; docs/contracts/ta-170-wp5b-layout.md, CTO rulings §9): the config layout
//! at O(1). Task (1): the per-key config records, the venue resolver, the lazy `Dispatch` and the tolerant readers.
use super::*;
use crate::platform::dispatch::Dispatch;
use crate::platform::model::*;
use crate::platform::records::*;
use crate::platform::{self};

const RHEA: &str = "v2.ref-finance.near";

/// The Q4 ceiling's recovery rows (§1: 1,344 over 6 generations): 224 per older generation, every one a removed
/// overlay entry, written through the code's own write path (`platform::save`).
fn write_recovery_rows(n: usize) {
    let old = platform::load();
    let mut new = old.clone();
    let mut pc = old.pc.clone().unwrap_or_else(|| Pc::compiled(100));
    pc.venue_gen = 6;
    for i in 0..n {
        let g = GoneVenue {
            idx: (i % OVERLAY_SLOTS) as u8,
            gen: (i / OVERLAY_SLOTS) as u32,
            family: DexKind::RheaClassic,
            quote: None,
            token_rule: None,
        };
        pc.atoms.push((ItemKey::new(S_VENUES, 0, &format!("pool{i}.gone.near")), Val::Gone(Box::new(g))));
    }
    pc.atoms.sort_by(|x, y| x.0.cmp(&y.0));
    new.pc = Some(pc);
    platform::save(&old, &new);
}

/// The gas `Dispatch::load` and one venue lookup burn on a fresh account holding `n` recovery rows (the mocked
/// VM counts host gas: the storage reads of every record the call touches).
fn dispatch_gas(n: usize) -> u64 {
    let c = new_account();
    write_recovery_rows(n);
    let g0 = env::used_gas().as_gas();
    let d = Dispatch::load(&c.dex_allowlist, 100, &a("fees.near"), T0);
    assert!(d.row(RHEA).is_some());
    let used = env::used_gas().as_gas() - g0;
    // outside the measured window: the rows were stored, and a recovery row still resolves by its id, every
    // flag off (recovery is never blocked)
    if n > 0 {
        let r = d.row("pool7.gone.near").map(|r| r.spec.clone()).expect("a recovery row resolves by id");
        assert!(!(r.enabled || r.orderable || r.chain_leg || r.relayer), "a recovery row has every flag off");
    }
    used
}

/// G7 flatness (§8 "flatness, new"): a config reader's burn does not grow with the table. At the base every reader
/// decodes all of `pc`, recovery rows included (§2 cause 1), so the 1,344-row shape reads ~60 KB more.
#[test]
fn wp5b_dispatch_load_flat_in_recovery_rows() {
    let fresh = dispatch_gas(0);
    let ceiling = dispatch_gas(1_344);
    println!("wp5b flatness: Dispatch::load + one lookup = {fresh} gas fresh, {ceiling} gas at 1,344 recovery rows");
    // margin: 5 Ggas (0.005 TGas), against the ~0.3 TGas a 1,344-row `pc` adds to one read at 5.61 Mgas a byte
    assert!(
        ceiling.abs_diff(fresh) <= 5_000_000_000,
        "Dispatch::load grows with the recovery rows: {fresh} gas fresh vs {ceiling} gas at 1,344"
    );
}

/// Today's (2094835c2) `dispatch::table` and `dispatch::row_in`, kept as the equivalence oracle's reference: the
/// table built by walking every row, the older of two overlapping rows kept (`age`).
mod old {
    use crate::platform::dispatch::{label_family, label_parent, overlay_plannable, DVenue};
    use crate::platform::effective::Effective;
    use crate::platform::model::*;
    use std::collections::BTreeMap;

    pub fn table(eff: &Effective, f: &Facts) -> Vec<DVenue> {
        let rows: Vec<DVenue> = eff
            .all_venues(f)
            .into_iter()
            .map(|(id, index, spec)| DVenue { gone: eff.gone(&id), id, index, spec })
            .collect();
        let plannable = |r: &DVenue| r.index < BASE_SLOTS || overlay_plannable(&r.id, &r.spec);
        let mut exact: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
        let mut label: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
        let mut under: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
        fn oldest<'a>(m: &mut BTreeMap<&'a str, (bool, usize)>, k: &'a str, a: (bool, usize)) {
            let e = m.entry(k).or_insert(a);
            *e = (*e).min(a);
        }
        for r in rows.iter().filter(|r| plannable(r)) {
            if label_family(r.spec.family) {
                oldest(&mut label, r.id.as_str(), age(r));
            } else {
                oldest(&mut exact, r.id.as_str(), age(r));
                if let Some(p) = label_parent(&r.id) {
                    oldest(&mut under, p, age(r));
                }
            }
        }
        let older = |m: &BTreeMap<&str, (bool, usize)>, k: &str, a| m.get(k).is_some_and(|o| *o < a);
        rows.iter()
            .filter(|r| {
                let a = age(r);
                let overlapped = if label_family(r.spec.family) {
                    older(&label, &r.id, a) || older(&under, &r.id, a)
                } else {
                    older(&exact, &r.id, a) || label_parent(&r.id).is_some_and(|p| older(&label, p, a))
                };
                r.index < BASE_SLOTS || (plannable(r) && !overlapped)
            })
            .cloned()
            .collect()
    }

    fn age(r: &DVenue) -> (bool, usize) {
        ((BASE_SLOTS..VENUE_SLOTS).contains(&r.index), r.index)
    }

    pub fn row_in<'a>(rows: &'a [DVenue], venue: &str) -> Option<&'a DVenue> {
        venue.parse::<near_sdk::AccountId>().ok()?;
        rows.iter()
            .find(|r| !r.by_label() && r.id == venue)
            .or_else(|| rows.iter().find(|r| r.matches(venue)))
    }
}

/// Writes venue atoms (base patches, overlay entries, recovery rows) through the code's own write path.
fn put(atoms: Vec<(ItemKey, Val)>, gen: u32) -> Pc {
    let old = platform::load();
    let mut new = old.clone();
    let mut pc = old.pc.clone().unwrap_or_else(|| Pc::compiled(100));
    pc.venue_gen = gen;
    pc.atoms.extend(atoms);
    pc.atoms.sort_by(|x, y| x.0.cmp(&y.0));
    new.pc = Some(pc.clone());
    platform::save(&old, &new);
    pc
}

fn entry(id: &str, idx: u8, fam: DexKind) -> (ItemKey, Val) {
    (ItemKey::new(S_VENUES, 0, id), Val::Venue(Some(Box::new(VenueSpec::default_for(fam, Some(idx))))))
}

const UMBRA: DexKind = DexKind::TokenCurve(crate::venues::TokenPad::Umbra);

/// The oracle's ids (rows and venues), families and cases.
const IDS: [&str; 12] = [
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
    "e.c.near",
];
const VENUES: [&str; 16] = [
    "f1.near",
    "f2.near",
    "pool.near",
    "a.f1.near",
    "b.f1.near",
    "z.f1.near",
    "x.a.f1.near",
    "a.f2.near",
    "q.f2.near",
    "a.pool.near",
    "c.near",
    "d.c.near",
    "e.c.near",
    "y.c.near",
    "near",
    "tok.pool.near",
];
const FAMS: [DexKind; 6] =
    [DexKind::ShardsToken, UMBRA, CHIPFI, DexKind::RheaClassic, DexKind::Plach, DexKind::Kelytra];
const CASES: usize = 300;

/// One random config: a base table, the venue atoms (base patches, overlay entries, recovery rows), this generation,
/// and each overlay row's age as written: an older generation's recovery row (1, its generation, its index), else
/// (2, 0, its index), the order 2094835c2's `age` gives, without `older_index`.
struct Draw {
    base: Vec<Dex>,
    atoms: Vec<(ItemKey, Val)>,
    gen: u32,
    raw: std::collections::BTreeMap<String, (u8, u32, u8)>,
}

/// The oracle's configs, the same sequence on every call of a fresh `draws()`.
fn draws() -> impl FnMut() -> Draw {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    move || {
        let mut rnd = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut pool = IDS.to_vec();
        for i in (1..pool.len()).rev() {
            pool.swap(i, rnd(i + 1));
        }
        let nbase = rnd(4);
        let base: Vec<Dex> =
            pool[..nbase].iter().map(|id| Dex { id: a(id), kind: FAMS[rnd(FAMS.len())] }).collect();
        let mut atoms: Vec<(ItemKey, Val)> = vec![];
        // base patches: a base entry switched off, or its relayer flag off
        for d in base.iter() {
            if rnd(3) == 0 {
                let mut s = VenueSpec::default_for(d.kind, None);
                (s.enabled, s.relayer) = (rnd(2) == 0, rnd(2) == 0);
                // W2b: `orderable` off too (`["*"]` reads it), with no new draw
                s.orderable = d.id.as_str().len() % 2 == 0;
                atoms.push((ItemKey::new(S_VENUES, 0, d.id.as_str()), Val::Venue(Some(Box::new(s)))));
            }
        }
        let mut idxs: Vec<u8> = (0..40).collect();
        for i in (1..idxs.len()).rev() {
            idxs.swap(i, rnd(i + 1));
        }
        // this generation 1..=3: a recovery row of this generation or of any older one (two or more when >= 2)
        let gen = 1 + rnd(3) as u32;
        let mut raw = std::collections::BTreeMap::new();
        for (n, id) in pool[nbase..].iter().enumerate() {
            let (fam, idx) = (FAMS[rnd(FAMS.len())], idxs[n]);
            // W2b: a recovery row with a `token_rule` at every fifth index too
            let rule = (idx % 5 == 1).then(|| TokenRule { under: vec![], exact: vec![] });
            let gone = |gen| {
                Val::Gone(Box::new(GoneVenue {
                    idx,
                    gen,
                    family: fam,
                    quote: None,
                    token_rule: rule.clone(),
                }))
            };
            let (v, age) = match rnd(5) {
                0 | 1 => {
                    // W2b: `orderable` off at every third index (`["*"]` reads it), with no new draw
                    let mut s = VenueSpec::default_for(fam, Some(idx));
                    s.orderable &= idx % 3 != 0;
                    // and a `token_rule` at every fifth (`overlay_plannable` reads whether there is one)
                    s.token_rule = (idx % 5 == 0).then(|| TokenRule { under: vec![], exact: vec![] });
                    (Val::Venue(Some(Box::new(s))), (2, 0, idx))
                }
                2 => (gone(gen), (2, 0, idx)),
                _ => {
                    let g = rnd(gen as usize) as u32;
                    (gone(g), (1, g, idx))
                }
            };
            if rnd(6) == 0 {
                continue;
            }
            raw.insert(id.to_string(), age);
            atoms.push((ItemKey::new(S_VENUES, 0, id), v));
        }
        Draw { base, atoms, gen, raw }
    }
}

/// Equivalence oracle (WP5b §8): on random reachable configs (base patches, overlay entries, removals, recovery
/// rows of this generation and of up to three older ones, label families, ids under a label parent, a recovery row
/// under a label parent through a bump), every venue resolves through the per-key reader to the row today's walk
/// picks, with the same flags and spec (the index too, but for an older generation's recovery row), and planning
/// sees the same rows. Where two overlay rows claim a venue the reader fails closed instead (Q-H), and only there;
/// recovery (`Lenient`) then reads the older claimant: named here from the rows' generation and index as written,
/// not through `older_index` (so this checks its ordering across bumps), it is the row today's walk kept wherever
/// that walk kept one for the venue.
#[test]
fn wp5b_resolver_equals_todays_table() {
    use crate::platform::dispatch::{label_family, label_parent, overlay_plannable, Lenient, Overlap};
    use crate::platform::effective::Effective;
    use crate::venues::Table;
    let mut draw = draws();
    let recipient = a("fees.near");
    let (mut compared, mut overlaps, mut older) = (0, 0, 0);
    // overlaps where today's walk kept the older claimant / kept no row for the venue / both claimants were older
    // generations' recovery rows of two different generations
    let (mut kept_old, mut kept_none, mut cross_gen) = (0, 0, 0);
    for _ in 0..CASES {
        new_account();
        let Draw { base, atoms, gen, raw } = draw();
        let pc = put(atoms, gen);
        let px = platform::load().px.unwrap_or_else(|| Px::empty(0));
        let eff = Effective { pc, px, allocated: true, po: Po::default(), vt: None };
        let f = Facts { base: &base, creation_fee: 100, creation_recipient: &recipient };
        let want = old::table(&eff, &f);
        let fz: Vec<crate::venues::Frozen> = want.iter().filter_map(|r| r.frozen()).collect();
        let rows_old = crate::venues::Rows {
            allow: std::borrow::Cow::Owned(crate::venues::allow_of(&fz)),
            rules: std::borrow::Cow::Owned(fz.clone()),
        };
        let d = Dispatch::load(&base, 100, &recipient, T0);
        // the plannable overlay rows today's walk sees, to name the Q-H cases independently of the reader
        let rows: Vec<(String, usize, VenueSpec)> = eff
            .all_venues(&f)
            .into_iter()
            .filter(|(id, i, s)| *i >= BASE_SLOTS && overlay_plannable(id, s))
            .collect();
        let base_label = |p: &str| base.iter().any(|b| label_family(b.kind) && b.id == p);
        let base_under =
            |p: &str| base.iter().any(|b| !label_family(b.kind) && label_parent(b.id.as_str()) == Some(p));
        let under =
            |p: &str| rows.iter().any(|(id, _, s)| !label_family(s.family) && label_parent(id) == Some(p));
        for v in VENUES {
            let parent = label_parent(v);
            let e = rows
                .iter()
                .any(|(id, _, s)| !label_family(s.family) && id == v && !parent.is_some_and(base_label));
            let l = parent.filter(|p| rows.iter().any(|(id, _, s)| label_family(s.family) && id == p));
            if (e && l.is_some()) || l.is_some_and(|p| !base_under(p) && under(p)) {
                let Err(Overlap(claimants)) = d.resolve(v) else {
                    panic!("{v}: two overlay rows claim it, the reader fails closed")
                };
                overlaps += 1;
                // the claimants: the venue's exact row (no base label row over it), its parent's label row (no base
                // exact row under it: base wins); recovery reads them all, older first as written
                let ce = rows
                    .iter()
                    .find(|(id, _, s)| !label_family(s.family) && id == v && !parent.is_some_and(base_label));
                let cl = parent
                    .filter(|p| !base_under(p))
                    .and_then(|p| rows.iter().find(|(id, _, s)| label_family(s.family) && id == p));
                let mut want_ids: Vec<&str> = [ce, cl].into_iter().flatten().map(|r| r.0.as_str()).collect();
                want_ids.sort_by_key(|id| raw[*id]);
                let got_ids: Vec<&str> = claimants.iter().map(|r| r.id.as_str()).collect();
                assert_eq!(got_ids, want_ids, "{v}: the claimants, older first");
                let kept = &claimants[0];
                if let (Some(x), Some(y)) = (ce, cl) {
                    let (gx, gy) = (raw[x.0.as_str()], raw[y.0.as_str()]);
                    if gx.0 == 1 && gy.0 == 1 && gx.1 != gy.1 {
                        cross_gen += 1;
                    }
                }
                // the row today's walk kept for the venue, where it kept one, is that row
                match old::row_in(&want, v) {
                    Some(o) => {
                        assert_eq!(
                            (&o.id, &o.spec, o.gone),
                            (&kept.id, &kept.spec, kept.gone),
                            "{v}: as today"
                        );
                        kept_old += 1;
                    }
                    None => kept_none += 1,
                }
                // planning in a recovery op sees those rows in that order (each a row planning reads: `frozen`)
                let ids: Vec<String> = Lenient(&d).hits(&a(v)).iter().map(|h| h.dex.id.to_string()).collect();
                let want_hits: Vec<String> =
                    claimants.iter().filter(|r| r.frozen().is_some()).map(|r| r.id.clone()).collect();
                assert_eq!(ids, want_hits, "{v}: recovery planning");
                continue;
            }
            let got = d.row(v);
            let was = old::row_in(&want, v);
            assert_eq!(got.is_some(), was.is_some(), "{v}: resolves");
            if let (Some(g), Some(o)) = (got, was) {
                assert_eq!((&g.id, &g.spec, g.gone), (&o.id, &o.spec, o.gone), "{v}");
                if o.index < VENUE_SLOTS {
                    assert_eq!(g.index, o.index, "{v}");
                } else {
                    older += 1;
                }
                compared += 1;
            }
            // planning sees the same rows in the same order (a base row at its base position)
            let key = |h: &crate::venues::Hit| (h.dex.id.clone(), h.dex.kind, h.entry.clone().map(|e| e.id));
            let (hn, ho) = (d.hits(&a(v)), rows_old.hits(&a(v)));
            assert_eq!(hn.iter().map(key).collect::<Vec<_>>(), ho.iter().map(key).collect::<Vec<_>>(), "{v}");
            for (x, y) in hn.iter().zip(ho.iter()).filter(|(x, _)| x.pos < BASE_SLOTS) {
                assert_eq!(x.pos, y.pos, "{v}: a base row's position");
            }
        }
    }
    println!("wp5b oracle: {compared} venues compared ({older} older-generation rows), {overlaps} overlaps failed closed");
    println!(
        "wp5b oracle, recovery on an overlap: {kept_old} the row today's walk kept, {kept_none} where it kept no row \
         (recovery reads both claimants, end state 3), {cross_gen} between two older generations"
    );
    assert!(compared > 1_000 && overlaps > 50 && older > 50, "the generator reaches every case");
    assert!(kept_old > 50 && kept_none > 0 && cross_gen > 5, "the generator reaches every overlap case");
}

/// W5 (Q-C condition 2): on the oracle's random configs, `update_order(["*"])`'s snapshot (`update::wildcard`, one
/// `Dispatch` whose memos are shared per call) equals the rule as it was before W5 (9f711b650): every listed id
/// (`enumerate` over `kept`), then the two tokens, each kept when `order_dex` and `check(Use::order)` pass. The
/// reference is a copy of 9f711b650's `kept`, `enumerate`, `rows_of`, `row` and `hits` here, over the records and
/// `resolve` (its rules, unchanged by W5) on a fresh `Dispatch` for every lookup, so no answer is shared between
/// lookups and no W5 code builds the reference. A refusal (an overlapped token on a strict reader) is the same refusal.
#[test]
fn wp5b_wildcard_snapshot_equals_the_rule_before_w5() {
    use crate::platform::dispatch::{label_family, label_parent, overlay_plannable, DVenue, Use};
    use crate::venues::{Hit, Table};
    use std::panic::{catch_unwind, AssertUnwindSafe};
    /// 9f711b650's `rows_of` (a strict reader: an overlap refuses by name).
    fn old_rows(fresh: &dyn Fn() -> Dispatch, venue: &str) -> Vec<DVenue> {
        match fresh().resolve(venue) {
            Ok(r) => r,
            Err(_) => crate::fail(&format!("E_VENUE_OVERLAP:{venue}")),
        }
    }
    /// 9f711b650's `row`.
    fn old_row(fresh: &dyn Fn() -> Dispatch, venue: &str) -> Option<DVenue> {
        venue.parse::<AccountId>().ok()?;
        let rows = old_rows(fresh, venue);
        let exact = rows.iter().position(|r| !r.by_label() && r.id == venue);
        let i = exact.or_else(|| rows.iter().position(|r| r.matches(venue)))?;
        rows.into_iter().nth(i)
    }
    /// 9f711b650's `Table for Dispatch` (`hits_of(rows_of(venue))`).
    struct Fresh<'a>(&'a dyn Fn() -> Dispatch);
    impl Table for Fresh<'_> {
        fn hits(&self, venue: &AccountId) -> Vec<Hit> {
            old_rows(self.0, venue.as_str())
                .into_iter()
                .filter_map(|r| {
                    let fz = r.frozen()?;
                    let entry = (fz.quote.is_some() || fz.token_rule.is_some()).then(|| fz.clone());
                    Some(Hit { dex: fz.dex(), pos: r.index, entry })
                })
                .collect()
        }
    }
    let msg = |e: Box<dyn std::any::Any + Send>| {
        e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
    };
    let mut draw = draws();
    let recipient = a("fees.near");
    let (mut snapshots, mut listed, mut refused) = (0, 0, 0);
    let (mut snap_same, mut snap_injected) = (0, 0);
    for case in 0..CASES {
        new_account();
        let Draw { base, atoms, gen, .. } = draw();
        // W2c ruling 6: the snapshot leans on I1 (no exact overlay row under a label row, live or recovery) and I2 (no
        // label row under its own parent flag), which every sync keeps (`machine::overlaps_older`). A draw that breaks
        // one is an injected state no sync writes: the snapshot is compared there only where it still has to agree
        let label = |v: &Val| match v {
            Val::Venue(Some(x)) => label_family(x.family),
            Val::Gone(g) => label_family(g.family),
            _ => false,
        };
        let overlay: Vec<(&str, &Val)> = atoms
            .iter()
            .filter(|(k, _)| k.section == S_VENUES && !base.iter().any(|b| b.id.as_str() == k.key))
            .map(|(k, v)| (k.key.as_str(), v))
            .collect();
        let injected = overlay.iter().any(|(id, v)| {
            label(v) && overlay.iter().any(|(x, w)| !label(w) && label_parent(x) == Some(*id))
        });
        put(atoms.clone(), gen);
        let injected =
            injected || overlay.iter().any(|(id, v)| label(v) && env::storage_has_key(&rkey(Rk::Flag(id))));
        let fresh = || Dispatch::load(&base, 100, &recipient, T0);
        let on = |v: &AccountId| {
            crate::order_dex(&Fresh(&fresh), v)
                && old_row(&fresh, v.as_str()).is_some_and(|r| r.off_for(Use::order(false)).is_none())
        };
        // 9f711b650's `listed_ids` (`enumerate` over `kept`), from the records and `resolve` on a fresh `Dispatch`
        let old_kept = |id: &str| -> Option<String> {
            if base.iter().any(|b| b.id.as_str() == id) {
                return None;
            }
            let v = platform::read_row(id).unwrap_or_else(|_| crate::fail("E_STATE"))?;
            let (index, spec, _) = fresh().eff.overlay_row(&v)?;
            if !overlay_plannable(id, &spec) {
                return None;
            }
            if label_family(spec.family) {
                let under =
                    base.iter().any(|b| !label_family(b.kind) && label_parent(b.id.as_str()) == Some(id));
                return (!under && !env::storage_has_key(&rkey(Rk::Flag(id)))).then(|| id.to_string());
            }
            fresh().resolve(id).ok()?.into_iter().find(|x| x.id == id && x.index == index).map(|x| x.id)
        };
        let old_listed = || -> Vec<AccountId> {
            let gen = fresh().eff.pc.venue_gen;
            let mut ids: Vec<String> = base.iter().map(|b| b.id.to_string()).collect();
            for p in 0..N_OVERLAY_PAGES as u8 {
                let page = platform::read_index(p, gen).unwrap_or_else(|_| crate::fail("E_STATE"));
                ids.extend(page.iter().filter_map(|id| old_kept(id)));
            }
            ids.iter().filter_map(|id| id.parse().ok()).collect()
        };
        for k in 0..3 {
            let (ti, to) =
                (a(VENUES[(case + 5 * k) % VENUES.len()]), a(VENUES[(3 * case + k + 1) % VENUES.len()]));
            let before = catch_unwind(AssertUnwindSafe(|| {
                let mut s: Vec<AccountId> = old_listed().into_iter().filter(|v| on(v)).collect();
                for v in [&ti, &to] {
                    if !s.contains(v) && on(v) {
                        s.push(v.clone());
                    }
                }
                s
            }))
            .map_err(msg);
            let got =
                catch_unwind(AssertUnwindSafe(|| crate::update::wildcard(&fresh(), &ti, &to))).map_err(msg);
            assert_eq!(got, before, "case {case}: tokens {ti} / {to}");
            // W2b: the same rule over the rows the page indices carry (`Dispatch::snapshot`, what `update_order`
            // runs), on every id kind the draws hold (base, top-level overlay, one-label parents, older generations'
            // recovery rows, Q-H overlaps)
            let snap =
                catch_unwind(AssertUnwindSafe(|| crate::update::wildcard(&fresh().snapshot(), &ti, &to)))
                    .map_err(msg);
            if injected {
                snap_injected += 1;
            } else {
                assert_eq!(snap, before, "case {case}: tokens {ti} / {to}, over the indices");
                snap_same += 1;
            }
            match got {
                Ok(s) => {
                    snapshots += 1;
                    listed += s.len();
                }
                Err(_) => refused += 1,
            }
        }
    }
    println!("wp5b wildcard: {snapshots} snapshots ({listed} venues), {refused} refused as before");
    println!("wp5b wildcard over the indices: {snap_same} equal, {snap_injected} on injected I1/I2 breaks (not compared)");
    assert!(snapshots > 500 && listed > 1_000 && refused > 0, "the generator reaches every case");
    assert!(
        snap_same > 200,
        "the snapshot is compared on every draw that keeps I1 and I2 (228 of 900 when set)"
    );
}

/// Q-H (WP5b §8 "overlap fails closed"): an overlay label row and an exact overlay row under it both claim a venue:
/// the venue refuses `E_VENUE_OVERLAP:<venue>` on a swap path, and nothing moves.
#[test]
#[should_panic(expected = "E_VENUE_OVERLAP:b.x.near")]
fn wp5b_overlay_overlap_refuses_a_swap() {
    let c = new_account();
    put(vec![entry("x.near", 4, UMBRA), entry("b.x.near", 5, DexKind::RheaClassic)], 0);
    let d = c.dispatch(T0);
    d.venue("b.x.near", crate::platform::dispatch::Use::TRADE);
}

/// Q-H: the tolerant readers read the overlap as the venue off, never a panic (a send step refuses `venue_off`,
/// a tolerant table finds no row; recovery reads the older claimant), and a cancel and an owner withdraw run (they
/// read no venue).
#[test]
fn wp5b_overlap_reads_as_off_for_tolerant_readers() {
    use crate::venues::Table;
    let mut c = new_account();
    let id = place_buy(&mut c, NEAR, 5);
    put(vec![entry("x.near", 4, UMBRA), entry("b.x.near", 5, DexKind::RheaClassic)], 0);
    assert!(!c.send_ok("f1", &["b.x.near"], "on_test"), "a send step refuses it");
    assert!(get_logs().iter().any(|l| l.contains("send_refused") && l.contains("venue_off")));
    let t = c.dispatch_tolerant().expect("readable");
    assert!(t.hits(&a("b.x.near")).is_empty(), "a tolerant reader: no row");
    assert!(t.hits(&a("c.x.near")).is_empty(), "nor any token of the label row");
    // recovery reads the claimants instead, older first (the label row, index 4 < 5); a token of the label row with no
    // exact row of its own has the label row only
    let rec = crate::platform::dispatch::Lenient(&t);
    let ids = |v: &str| rec.hits(&a(v)).iter().map(|h| h.dex.id.to_string()).collect::<Vec<_>>();
    assert_eq!(
        (ids("b.x.near"), ids("c.x.near")),
        (vec!["x.near".into(), "b.x.near".into()], vec!["x.near".into()])
    );
    assert!(c.send_ok("f1", &[RHEA], "on_test"), "a base venue is untouched");
    assert!(!c
        .get_effective_venues()
        .iter()
        .any(|v| v.id.as_str() == "x.near" || v.id.as_str() == "b.x.near"));
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    c.cancel_order(U64(id));
    assert!(c.get_orders().is_empty(), "cancel_order runs");
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    c.owner_withdraw(None, U128(1), a("owner.near"));
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    c.owner_withdraw_home(None, U128(1));
    ctx("owner.near", 1, 10 * NEAR, T0 + 1);
    c.owner_withdraw_all(a("owner.near"), vec![]);
}

/// Base wins (Q-H, as 1.6.0): an overlay exact row one label under a base label row resolves to the base row, and an
/// overlay label row over a base exact row under it is no row.
#[test]
fn wp5b_base_row_wins_over_an_overlay_row() {
    new_account();
    put(vec![entry("a.f1.near", 3, DexKind::RheaClassic), entry("pool.near", 4, UMBRA)], 0);
    let base = vec![
        Dex { id: a("f1.near"), kind: DexKind::ShardsToken },
        Dex { id: a("a.pool.near"), kind: DexKind::RheaClassic },
    ];
    let d = Dispatch::load(&base, 100, &a("fees.near"), T0);
    let r = d.row("a.f1.near").expect("resolves");
    assert_eq!((r.id.as_str(), r.index), ("f1.near", 0), "the base label row");
    let r = d.row("a.pool.near").expect("resolves");
    assert_eq!((r.id.as_str(), r.index), ("a.pool.near", 1), "the base exact row");
    assert!(d.row("b.pool.near").is_none(), "the overlay label row over a base exact row is no row");
}

/// CTO 24 Nov 06:05Z (`update.rs`'s `["*"]` relies on it): an overlay record at a base exact id is no row
/// (`Dispatch::overlay` returns none for an id the base holds), so `listed_ids` (`enumerate`, `get_effective_venues`)
/// lists that id once, as the base row, and still lists the other overlay rows. A guard: green before and after.
#[test]
fn wp5b_listed_ids_hold_a_base_id_once() {
    new_account();
    put(vec![entry("pool.near", 3, DexKind::RheaClassic), entry("other.near", 4, DexKind::RheaClassic)], 0);
    let base = vec![Dex { id: a("pool.near"), kind: DexKind::RheaClassic }];
    let d = Dispatch::load(&base, 100, &a("fees.near"), T0);
    let ids = d.listed_ids();
    assert_eq!(ids.iter().filter(|v| v.as_str() == "pool.near").count(), 1, "{ids:?}");
    assert!(ids.iter().any(|v| v.as_str() == "other.near"), "the other overlay row is listed: {ids:?}");
    assert_eq!(d.row("pool.near").expect("resolves").index, 0, "the base row");
}

/// WP5b §3 (Q-D): no new key equals or prefixes a raw key or collection prefix this crate writes, nor the other way
/// round (read from the source: every `&[u8] = b"..."` constant, `o` + u64 and `STATE`).
#[test]
fn wp5b_new_keys_collide_with_no_existing_key() {
    fn walk(d: &std::path::Path, out: &mut Vec<Vec<u8>>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                for line in std::fs::read_to_string(&p).unwrap().lines() {
                    if let Some(rest) = line.split_once("&[u8] = b\"").map(|x| x.1) {
                        if let Some(k) = rest.split_once('"').map(|x| x.0) {
                            out.push(k.as_bytes().to_vec());
                        }
                    }
                }
            }
        }
    }
    let mut existing: Vec<Vec<u8>> = vec![b"o".to_vec(), b"STATE".to_vec()];
    walk(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut existing);
    let new: Vec<&[u8]> = vec![K_VROW, K_VIDX, K_VFLAG, K_RPAGE, K_SPAGE, K_VPLACH];
    existing.retain(|e| !new.contains(&e.as_slice()));
    assert!(existing.len() > 50, "the scan found the crate's keys: {}", existing.len());
    for n in &new {
        for e in &existing {
            let (ns, es) = (String::from_utf8_lossy(n), String::from_utf8_lossy(e));
            assert!(!n.starts_with(e) && !e.starts_with(n), "{ns} vs {es}");
        }
        // nor one another (W2's `vl` is a whole 2-byte key: no other key starts with it, it starts with none)
        for m in new.iter().filter(|m| *m != n) {
            assert!(!n.starts_with(m), "{} vs {}", String::from_utf8_lossy(n), String::from_utf8_lossy(m));
        }
    }
    // every new key is built by `rkey`, under its own prefix
    assert_eq!(rkey(Rk::Row("a.near")), b"vra.near".to_vec());
    assert_eq!(rkey(Rk::Index(BASE_IDX, 3)), vec![b'v', b'i', 8]);
    assert_eq!(rkey(Rk::Index(2, 3)), vec![b'v', b'i', 2, 3, 0, 0, 0]);
    assert_eq!(rkey(Rk::Flag("near")), b"vpnear".to_vec());
    assert_eq!(rkey(Rk::Relayer(3)), vec![b'v', b'k', 3]);
    assert_eq!(rkey(Rk::Section(S_COSIGN)), vec![b'v', b's', S_COSIGN]);
    assert_eq!(rkey(Rk::Plach), b"vl".to_vec());
}

// ------------------------------------------------ Q-H recovery: an overlapped venue resolves as at the base

use super::v170_frozen::{
    account_with, classic_msg, outcome, records, restrict, sell_on, sent, MEME, SHARDS_F, SHARDS_T,
};

const PAD: &str = "pad.near";
const CHIPFI: DexKind = DexKind::TokenCurve(crate::venues::TokenPad::Chipfi);

/// One recovery op (lib.rs `run`: the ops that read `recover`): the venue it names, the row that serves it (the
/// venue's own exact row, or for a label family its parent's label row), and the call it sends.
struct Rec {
    name: &'static str,
    venue: &'static str,
    row: &'static str,
    fam: DexKind,
    ops: fn() -> Vec<Op>,
    method: &'static str,
}

fn recs() -> Vec<Rec> {
    use crate::venues::{ClaimAction, CurveClaim};
    vec![
        Rec {
            name: "DexWithdraw",
            venue: "rhea.pad.near",
            row: "rhea.pad.near",
            fam: DexKind::RheaClassic,
            ops: || vec![Op::DexWithdraw { dex: a("rhea.pad.near"), token: a(MEME), amount: None }],
            method: "claim_lostfound",
        },
        Rec {
            name: "PlachWithdraw",
            venue: "plach.pad.near",
            row: "plach.pad.near",
            fam: DexKind::Plach,
            ops: || {
                vec![Op::PlachWithdraw {
                    dex: a("plach.pad.near"),
                    asset_id: "nep141:meme.near".into(),
                    amount: None,
                }]
            },
            method: "withdraw",
        },
        Rec {
            name: "PlachRegisterAssets",
            venue: "plach.pad.near",
            row: "plach.pad.near",
            fam: DexKind::Plach,
            ops: || {
                vec![Op::PlachRegisterAssets {
                    dex: a("plach.pad.near"),
                    asset_ids: vec!["nep141:meme.near".into()],
                }]
            },
            method: "register_assets",
        },
        Rec {
            name: "ShardsWithdrawQuote",
            venue: SHARDS_T,
            row: SHARDS_F,
            fam: DexKind::ShardsToken,
            ops: || vec![Op::ShardsWithdrawQuote { token: a(SHARDS_T) }],
            method: "withdraw_quote",
        },
        Rec {
            name: "CurveClaim (ChipfiClaim, a label family)",
            venue: "tok.pad.near",
            row: PAD,
            fam: CHIPFI,
            ops: || {
                vec![Op::CurveClaim(CurveClaim {
                    venue: a("tok.pad.near"),
                    action: ClaimAction::ChipfiClaim,
                    market: None,
                    token: None,
                    amount: None,
                })]
            },
            method: "claim",
        },
        Rec {
            name: "CurveClaim (KelytraWithdraw)",
            venue: "kel.pad.near",
            row: "kel.pad.near",
            fam: DexKind::Kelytra,
            ops: || {
                vec![Op::CurveClaim(CurveClaim {
                    venue: a("kel.pad.near"),
                    action: ClaimAction::KelytraWithdraw,
                    market: None,
                    token: Some(a("wrap.near")),
                    amount: Some(U128(5)),
                })]
            },
            method: "withdraw",
        },
        // a storage target is an exact row only: a label family's venue is no target at the base either (lib.rs
        // `kind_in`: `.find(|d| &d.id == id && !venues::is_factory_entry(d.kind))`)
        Rec {
            name: "StorageDeposit (storage target)",
            venue: "rhea.pad.near",
            row: "rhea.pad.near",
            fam: DexKind::RheaClassic,
            ops: || vec![Op::StorageDeposit { token: a("rhea.pad.near"), amount: U128(NEAR / 100) }],
            method: "storage_deposit",
        },
    ]
}

/// The state of the row that serves a recovery op's venue (venue generation 1).
#[derive(Clone, Copy, Debug)]
enum St {
    On,
    SwitchedOff,
    Removed,
    RemovedOlderGen,
    /// Shape A: the op's row and the other claimant (an exact op: its parent's label row; a label op: an exact row
    /// at its venue), both this generation's overlay rows, the op's row the older (2 < 6).
    OverlapA,
    /// Shape B: a label row of this generation over an older generation's exact recovery row under it (an exact op:
    /// its own row is that recovery row; a label op: the recovery row is another id under the label row).
    OverlapB,
    /// Shape A with the op's row the newer (6 > 2): the older claimant is of the other family, and the op takes its
    /// own row, second in `Overlap` (the base walk kept only the other).
    OverlapNewer,
    /// The base walk kept no row for the venue: its exact row (index 6) under its parent's label row (index 4), and an
    /// older generation's exact recovery row at `w.<parent>`, older than the label row, so that walk drops the label
    /// row and, the label row being older, the exact row too. Both claimants serve their own ops.
    NoneKept,
}

/// A fresh account with `rec`'s venue in state `st`, written as a sync writes it, and the `pc` written (every atom:
/// a reload lists no older generation's recovery row, which is read by its id).
fn account_in(rec: &Rec, st: St) -> (TradingAccount, Pc) {
    use crate::platform::dispatch::label_parent;
    let c = account_with(&[]);
    let label = rec.row != rec.venue;
    let parent = label_parent(rec.venue).unwrap().to_string();
    let cur = |f: DexKind, idx: u8| Val::Venue(Some(Box::new(VenueSpec::default_for(f, Some(idx)))));
    let gone = |f: DexKind, idx: u8, gen: u32| {
        Val::Gone(Box::new(GoneVenue { idx, gen, family: f, quote: None, token_rule: None }))
    };
    let (other, other_fam) =
        if label { (rec.venue.to_string(), DexKind::RheaClassic) } else { (parent.clone(), UMBRA) };
    let row = rec.row.to_string();
    let atoms: Vec<(String, Val)> = match st {
        St::On | St::SwitchedOff => vec![(row, cur(rec.fam, 3))],
        St::Removed => vec![(row, gone(rec.fam, 3, 1))],
        St::RemovedOlderGen => vec![(row, gone(rec.fam, 3, 0))],
        St::OverlapA => vec![(row, cur(rec.fam, 2)), (other, cur(other_fam, 6))],
        St::OverlapB if label => {
            vec![(row, cur(rec.fam, 2)), (format!("w.{parent}"), gone(DexKind::RheaClassic, 6, 0))]
        }
        St::OverlapB => vec![(row, gone(rec.fam, 6, 0)), (parent, cur(UMBRA, 2))],
        St::OverlapNewer => vec![(row, cur(rec.fam, 6)), (other, cur(other_fam, 2))],
        St::NoneKept => vec![
            (row, cur(rec.fam, if label { 4 } else { 6 })),
            (other, cur(other_fam, if label { 6 } else { 4 })),
            (format!("w.{parent}"), gone(DexKind::RheaClassic, 1, 0)),
        ],
    };
    let mut written = None;
    records(|r| {
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(100));
        pc.venue_gen = 1;
        pc.atoms.extend(atoms.into_iter().map(|(id, v)| (ItemKey::new(S_VENUES, 0, &id), v)));
        pc.atoms.sort_by(|x, y| x.0.cmp(&y.0));
        written = Some(pc.clone());
    });
    if matches!(st, St::SwitchedOff) {
        restrict(BASE_SLOTS + 3, VF_ENABLED);
    }
    (c, written.unwrap())
}

/// `rec`'s ops on its venue in state `st` as a device execute (with `swap`, a sell on a base venue after them, so the
/// execute reads the config strictly; without, a recovery-only execute reads it tolerantly). "ok" only when the op's
/// call was sent.
fn recover_in(rec: &Rec, st: St, swap: bool) -> String {
    let mut c = account_in(rec, st).0;
    // the mocked VM's own host costs (tests.rs MOCK_PREPAID_TGAS) run past 300 beside the swap since GAS_CALLBACK 22
    ctx_gas(me().as_str(), 0, 10 * NEAR, T0 + 1, crate::tests::MOCK_PREPAID_TGAS);
    let mut ops = (rec.ops)();
    if swap {
        ops.push(sell_on(RHEA, classic_msg(MEME, "wrap.near", Some(1_000), 5)));
    }
    match outcome(|| exec(&mut c, ops, "rc", 2 * NEAR)) {
        r if r == "ok" && !sent(rec.venue, Some(rec.method)) => format!("ok, but no {} sent", rec.method),
        r => r,
    }
}

/// W1 send-back (Q-H): an overlap never takes recovery away. In both overlap shapes, every recovery op on the venue
/// resolves to its own claimant (`Overlap`: both, older first by `age`) and runs: in a recovery-only execute (the
/// tolerant table) and in one that read the config for a swap (the dispatch).
#[test]
fn wp5b_recovery_on_an_overlapped_venue_runs_as_at_the_base() {
    let mut bad = vec![];
    for rec in recs() {
        for st in [St::OverlapA, St::OverlapB] {
            for swap in [false, true] {
                let r = recover_in(&rec, st, swap);
                if r != "ok" {
                    bad.push(format!("{} {st:?} swap={swap}: {r}", rec.name));
                }
            }
        }
    }
    assert!(bad.is_empty(), "recovery refused on an overlapped venue:\n{}", bad.join("\n"));
}

/// End state (3), the lib.rs:1278-1281 semantics at 2094835c2, and the CTO's 05:24Z ruling: no recovery op returns
/// `E_VENUE_OVERLAP` or `E_BAD_DEX` for a venue whose row of the op's own kind exists, in any state: on, switched
/// off, removed (a recovery row, an older generation's too) or overlapped, whether that row is the older claimant
/// (shapes A and B), the newer (`OverlapNewer`), or one of two the base walk dropped both of (`NoneKept`: the walk
/// gave `E_BAD_DEX`; asserted below). Each op takes the first row of its own kind through its selector (`kind_in`,
/// `assert_kind`, `assert_shards`, `plan_claim`'s venue match). Out of scope, as at the base: an overlay label row
/// over a base exact row under it is no row (base wins, `wp5b_base_row_wins_over_an_overlay_row`).
#[test]
fn wp5b_recovery_never_refuses_a_venue_whose_row_exists() {
    use crate::platform::effective::Effective;
    let mut bad = vec![];
    for rec in recs() {
        // NoneKept is a shape the base walk kept no row for
        let (c, pc) = account_in(&rec, St::NoneKept);
        let px = platform::load().px.unwrap_or_else(|| Px::empty(0));
        let eff = Effective { pc, px, allocated: true, po: Po::default(), vt: None };
        let recipient = a("fees.near");
        let f = Facts { base: &c.dex_allowlist, creation_fee: 100, creation_recipient: &recipient };
        let kept = old::row_in(&old::table(&eff, &f), rec.venue).cloned();
        assert!(kept.is_none(), "{}: the base kept no row: {kept:?}", rec.name);
        let states = [
            St::On,
            St::SwitchedOff,
            St::Removed,
            St::RemovedOlderGen,
            St::OverlapA,
            St::OverlapB,
            St::OverlapNewer,
            St::NoneKept,
        ];
        for st in states {
            for swap in [false, true] {
                let r = recover_in(&rec, st, swap);
                if r != "ok" {
                    bad.push(format!("{} {st:?} swap={swap}: {r}", rec.name));
                }
            }
        }
    }
    assert!(bad.is_empty(), "recovery refused:\n{}", bad.join("\n"));
}

/// W1 send-back 2, row 3: on every overlap the oracle draws (its configs on an account whose base is the three real
/// venues: none of the oracle's ids, so no base row wins there), each recovery op that a claimant of its own kind
/// serves runs, and every receipt it creates, but the account's own callbacks, goes to the venue it names: the `dex`
/// of DexWithdraw / PlachWithdraw / PlachRegisterAssets, the `token` of a StorageDeposit, the `token` ShardsWithdrawQuote
/// names (the Shards token: the venue itself), the `venue` a CurveClaim names (KelytraWithdraw on the exchange,
/// ChipfiClaim on the coin). Never the label row's factory or another row's id.
#[test]
fn wp5b_recovery_calls_only_the_venue_it_names() {
    use crate::platform::dispatch::{label_family, label_parent, overlay_plannable};
    use crate::platform::effective::Effective;
    use crate::venues::{ClaimAction, CurveClaim};
    let claim = |v: &str, action, token: Option<AccountId>, amount: Option<U128>| {
        Op::CurveClaim(CurveClaim { venue: a(v), action, market: None, token, amount })
    };
    let mut draw = draws();
    let recipient = a("fees.near");
    let (mut overlaps, mut runs, mut bad) = (0, 0, vec![]);
    for case in 0..CASES {
        let mut c = account_with(&[]);
        let Draw { atoms, gen, .. } = draw();
        super::v170_config::sync_ctx(T0);
        let pc = put(atoms, gen);
        let px = platform::load().px.unwrap_or_else(|| Px::empty(0));
        let eff = Effective { pc, px, allocated: true, po: Po::default(), vt: None };
        let base = c.dex_allowlist.clone();
        let f = Facts { base: &base, creation_fee: 100, creation_recipient: &recipient };
        let rows: Vec<(String, VenueSpec)> = eff
            .all_venues(&f)
            .into_iter()
            .filter(|(id, i, s)| *i >= BASE_SLOTS && overlay_plannable(id, s))
            .map(|(id, _, s)| (id, s))
            .collect();
        let d = Dispatch::load(&base, 100, &recipient, T0);
        for v in VENUES {
            if d.resolve(v).is_ok() {
                continue;
            }
            overlaps += 1;
            let parent = label_parent(v);
            let mut ops: Vec<(&str, Op)> = vec![];
            for (id, s) in rows.iter() {
                if !label_family(s.family) && id == v {
                    ops.push((
                        "StorageDeposit",
                        Op::StorageDeposit { token: a(v), amount: U128(NEAR / 100) },
                    ));
                    match s.family {
                        DexKind::RheaClassic => ops.push((
                            "DexWithdraw",
                            Op::DexWithdraw { dex: a(v), token: a(MEME), amount: None },
                        )),
                        DexKind::Plach => {
                            let asset = "nep141:meme.near".to_string();
                            ops.push((
                                "PlachWithdraw",
                                Op::PlachWithdraw { dex: a(v), asset_id: asset.clone(), amount: None },
                            ));
                            ops.push((
                                "PlachRegisterAssets",
                                Op::PlachRegisterAssets { dex: a(v), asset_ids: vec![asset] },
                            ));
                        }
                        DexKind::Kelytra => ops.push((
                            "KelytraWithdraw",
                            claim(v, ClaimAction::KelytraWithdraw, Some(a("wrap.near")), Some(U128(5))),
                        )),
                        _ => {}
                    }
                } else if label_family(s.family) && parent == Some(id.as_str()) {
                    match s.family {
                        DexKind::ShardsToken => {
                            ops.push(("ShardsWithdrawQuote", Op::ShardsWithdrawQuote { token: a(v) }))
                        }
                        // Umbra has no claim action (`plan_claim`): no recovery op is served by an Umbra row
                        f if f == CHIPFI => {
                            ops.push(("ChipfiClaim", claim(v, ClaimAction::ChipfiClaim, None, None)))
                        }
                        _ => {}
                    }
                }
            }
            for (n, (name, op)) in ops.into_iter().enumerate() {
                ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
                let r = outcome(|| exec(&mut c, vec![op], &format!("r{case}-{v}-{n}"), 2 * NEAR));
                let to: Vec<String> = near_sdk::test_utils::get_created_receipts()
                    .iter()
                    .map(|x| x.receiver_id.to_string())
                    .filter(|x| x != me().as_str())
                    .collect();
                if r != "ok" || to.is_empty() || to.iter().any(|x| x != v) {
                    bad.push(format!("case {case} {v} {name}: {r} -> {to:?}"));
                } else {
                    runs += 1;
                }
            }
        }
    }
    println!("wp5b receivers: {overlaps} overlapped venues, {runs} recovery ops ran, every receipt to the named venue");
    assert!(
        bad.is_empty(),
        "{} recovery ops refused or called another id:\n{}",
        bad.len(),
        bad[..bad.len().min(40)].join("\n")
    );
    assert!(
        overlaps > 100 && runs > 200,
        "the oracle's shapes are reached: {overlaps} overlaps, {runs} runs"
    );
}

/// Guards (green before and after): a swap through the same venues in the same shapes still refuses
/// `E_VENUE_OVERLAP:<venue>` (Q-H: strict readers fail closed).
#[test]
fn wp5b_swap_through_an_overlapped_venue_refuses() {
    use crate::platform::dispatch::E_VENUE_OVERLAP;
    let all = recs();
    for (rec, st) in
        [(&all[0], St::OverlapA), (&all[0], St::OverlapB), (&all[4], St::OverlapA), (&all[4], St::OverlapB)]
    {
        let mut c = account_in(rec, st).0;
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let ops = vec![sell_on(rec.venue, classic_msg(MEME, "wrap.near", Some(1_000), 5))];
        let want = format!("{E_VENUE_OVERLAP}:{}", rec.venue);
        assert_eq!(outcome(|| exec(&mut c, ops, "sw", 2 * NEAR)), want, "{} {st:?}", rec.name);
    }
}

/// CTO 24 Nov 05:37Z (merge row): a Kelytra deposit sends new funds into the venue, so it is a strict read, never a
/// recovery one (`Op::needs_config`, then `dsp().venue(.., Use::TRADE)` after `plan_claim`, lib.rs `run`): on an
/// overlapped Kelytra venue it refuses `E_VENUE_OVERLAP:<venue>` in every overlap shape, and nothing leaves the
/// account (no receipt to the exchange or the token; the NEAR balance unchanged).
#[test]
fn wp5b_kelytra_deposit_on_an_overlapped_venue_refuses_and_spends_nothing() {
    use crate::platform::dispatch::E_VENUE_OVERLAP;
    use crate::venues::{ClaimAction, CurveClaim};
    let all = recs();
    let rec = all.iter().find(|r| r.fam == DexKind::Kelytra).expect("a Kelytra rec");
    for st in [St::OverlapA, St::OverlapB, St::OverlapNewer] {
        let mut c = account_in(rec, st).0;
        ctx(me().as_str(), 0, 10 * NEAR, T0 + 1);
        let before = env::account_balance();
        let ops = vec![Op::CurveClaim(CurveClaim {
            venue: a(rec.venue),
            action: ClaimAction::KelytraDeposit,
            market: None,
            token: Some(a("wrap.near")),
            amount: Some(U128(NEAR / 10)),
        })];
        let want = format!("{E_VENUE_OVERLAP}:{}", rec.venue);
        assert_eq!(outcome(|| exec(&mut c, ops, "kd", 2 * NEAR)), want, "{st:?}");
        assert!(!sent(rec.venue, None) && !sent("wrap.near", None), "{st:?}: nothing sent");
        assert_eq!(env::account_balance(), before, "{st:?}: nothing spent");
    }
}

/// W2b: a base entry in each state the base index carries: no row (the entry as STATE has it, on), a patch that
/// switches it off (`enabled: false`) and `Val::Venue(None)`; and an overlay row at a base id (unreachable: parse
/// refuses an overlay entry at a base id, parse.rs "a base patch only on the base page"), which its page index lists.
/// An older generation's `Gone` row at a base id (in no index) is unreachable too: `dex_allowlist` is written only at
/// `init` and the state migration, and `kept_row` (machine.rs) makes no `Gone` row for a base id. `["*"]` over the indices (`Dispatch::snapshot`) equals
/// the rule over the rows in each, and lists the entry only in the first: a base entry the base index doesn't list
/// is read as having no row, which holds because every stored base row is listed there.
/// W2c ruling 6 (mutant 9 of `kept`'s snapshot answer): an exact overlay row one label under a base label row is no
/// row of the table (the base label row wins: `resolve_with`'s `e`). Unreachable by a sync (machine.rs
/// `overlaps_older` refuses an entry overlapping a base row), so injected here: `["*"]` over the indices leaves it out,
/// as the rule over the rows does.
#[test]
fn w2c_wildcard_snapshot_leaves_out_an_exact_row_under_a_base_label_row() {
    let base =
        vec![Dex { id: a("pad.near"), kind: UMBRA }, Dex { id: a("c.near"), kind: DexKind::RheaClassic }];
    let recipient = a("fees.near");
    new_account();
    put(vec![entry("x.pad.near", 7, DexKind::RheaClassic)], 1);
    let d = || Dispatch::load(&base, 100, &recipient, T0);
    let full = crate::update::wildcard(&d(), &a("wrap.near"), &a("near"));
    let snap = crate::update::wildcard(&d().snapshot(), &a("wrap.near"), &a("near"));
    assert!(!full.iter().any(|v| v.as_str() == "x.pad.near"), "{full:?}");
    assert_eq!(snap, full, "the exact row under the base label row");
}

#[test]
fn wp5b_wildcard_snapshot_reads_a_base_entry_in_each_state() {
    let base = vec![
        Dex { id: a("pool.near"), kind: DexKind::RheaClassic },
        Dex { id: a("c.near"), kind: DexKind::RheaClassic },
    ];
    let recipient = a("fees.near");
    let mut off = VenueSpec::default_for(DexKind::RheaClassic, None);
    off.enabled = false;
    let ovl = Val::Venue(Some(Box::new(VenueSpec::default_for(DexKind::RheaClassic, Some(7)))));
    let states = [
        ("no row", None),
        ("switched off", Some(Val::Venue(Some(Box::new(off))))),
        ("Venue(None)", Some(Val::Venue(None))),
        ("an overlay row", Some(ovl)),
    ];
    for (state, patch) in states {
        new_account();
        put(patch.map(|v| vec![(ItemKey::new(S_VENUES, 0, "pool.near"), v)]).unwrap_or_default(), 1);
        let d = || Dispatch::load(&base, 100, &recipient, T0);
        let full = crate::update::wildcard(&d(), &a("wrap.near"), &a("near"));
        let snap = crate::update::wildcard(&d().snapshot(), &a("wrap.near"), &a("near"));
        assert_eq!(snap, full, "{state}");
        if state != "an overlay row" {
            assert_eq!(
                snap.iter().any(|v| v.as_str() == "pool.near"),
                state == "no row",
                "{state}: {snap:?}"
            );
        }
        assert!(snap.iter().any(|v| v.as_str() == "c.near"), "{state}: {snap:?}");
    }
}
