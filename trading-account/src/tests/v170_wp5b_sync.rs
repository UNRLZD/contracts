//! TA 1.7.0 WP5b task W2 (card queue-contract; docs/contracts/ta-170-wp5b-layout.md §4, CTO rulings §9): the config
//! sync at O(page). A sync loads the base index, the indices of the overlay pages its read applies and their rows, and
//! the rows the read names by id; an older generation's recovery row is read only by its id. Every figure printed here
//! is the mocked VM's `used_gas` (host calls only: storage reads and writes by byte, logs); the on-chain burn is the
//! sandbox's (contracts/tests/tests/v170_wp5b_sync.rs).
use super::v170_config::{allocated, cfg_read, listed, refused, sync_ctx, synced};
use super::*;
use crate::platform::model::*;
use crate::platform::records::*;
use crate::platform::{self};
use near_sdk::serde_json::{json, Value};

/// The Q4 ceiling's generation: 1,344 recovery rows over the 6 older ones (§1).
const GEN: u32 = 6;

/// Stores venue rows (`atoms`) at venue generation `gen` through the code's own write path (`platform::save`).
fn put(atoms: Vec<(ItemKey, Val)>, gen: u32) {
    let old = platform::load();
    let mut new = old.clone();
    let mut pc = old.pc.clone().unwrap_or_else(|| Pc::compiled(100));
    pc.venue_gen = gen;
    pc.atoms.extend(atoms);
    pc.atoms.sort_by(|x, y| x.0.cmp(&y.0));
    new.pc = Some(pc);
    platform::save(&old, &new);
}

fn row(id: &str, v: Val) -> (ItemKey, Val) {
    (ItemKey::new(S_VENUES, 0, id), v)
}

/// The 1,344 recovery rows of the Q4 ceiling: every index of each of the 6 older generations, removed.
fn recovery_rows() -> Vec<(ItemKey, Val)> {
    (0..GEN)
        .flat_map(|g| (0..OVERLAY_SLOTS as u8).map(move |idx| (g, idx)))
        .map(|(gen, idx)| {
            let gone = GoneVenue { idx, gen, family: DexKind::RheaClassic, quote: None, token_rule: None };
            row(&format!("old{gen}x{idx:03}.gone.near"), Val::Gone(Box::new(gone)))
        })
        .collect()
}

fn overlay_page_mask(p: u8) -> u32 {
    1 << (PG_OVERLAY + p)
}

fn rhea_entry(id: &str, idx: usize) -> Value {
    json!({"id": id, "idx": idx, "family": "RheaClassic"})
}

/// The burn of a sync of overlay page 0 (28 new Rhea classic entries) on an account at generation `GEN`, with or
/// without the Q4 ceiling's rows on the other pages (1,344 recovery rows + 196 entries on pages 1..7).
fn page0_burn(ceiling: bool) -> u64 {
    let mut c = new_account();
    allocated();
    let mut atoms = vec![];
    if ceiling {
        atoms.extend(recovery_rows());
        for idx in 28..OVERLAY_SLOTS as u8 {
            let s = VenueSpec::default_for(DexKind::RheaClassic, Some(idx));
            atoms.push(row(&format!("cur{idx:03}.near"), Val::Venue(Some(Box::new(s)))));
        }
    }
    put(atoms, GEN);
    let entries: Vec<Value> = (0..28).map(|i| rhea_entry(&format!("new{i:03}.near"), i)).collect();
    let asked = overlay_page_mask(0);
    let raw = cfg_read(2, &json!({"venues": entries}), json!([]), GEN, asked);
    sync_ctx(T0);
    let g = env::used_gas().as_gas();
    c.apply_platform_pages(&raw, asked, NEAR);
    let used = env::used_gas().as_gas() - g;
    let d = synced();
    assert_eq!(d["applied"].as_array().map_or(0, |a| a.len()), 28, "{d}");
    assert_eq!(d["refused"].as_array().map_or(0, |a| a.len()), 0, "{d}");
    used
}

/// Proof 3 (§8 "sync O(page)"): one overlay page at the Q4 ceiling (1,344 older-generation recovery rows + 196
/// current rows on the other 7 pages) burns within 10 % of the same page on a fresh account. Red at 9ee00e96f: the
/// sync read every page index of the generation and every row they list (`try_load_with`).
#[test]
fn wp5b_sync_of_one_page_is_flat_at_the_q4_ceiling() {
    let fresh = page0_burn(false);
    let ceiling = page0_burn(true);
    println!("wp5b sync O(page): one overlay page = {fresh} gas fresh, {ceiling} gas at the Q4 ceiling");
    assert!(
        ceiling.abs_diff(fresh) * 10 <= fresh,
        "a one-page sync grows with the table: {fresh} gas fresh vs {ceiling} gas at the Q4 ceiling"
    );
}

/// An Aidols entry with the longest ids that stay valid (a row of about 180 B), as the published JSON and as stored.
fn aidols(idx: usize) -> (String, Value, VenueSpec) {
    let id = format!("cur{idx:03}-{}.near", "a".repeat(50));
    let quote = format!("q{idx:03}-{}.near", "b".repeat(50));
    let json = json!({"id": id, "idx": idx, "family": {"AidolsCurve": "Near"}, "quote": quote});
    let mut s = VenueSpec::default_for(DexKind::AidolsCurve(crate::venues::AidolsPad::Near), Some(idx as u8));
    s.quote = Some(a(&quote));
    (id, json, s)
}

/// Proof 4 (Q-G, §4): at the Q4 ceiling (1,344 recovery rows, 223 live Aidols entries whose rows weigh more than
/// 32 KiB together) a new overlay entry at the last index applies with its deposit: no `size` refusal. Red at
/// 9ee00e96f: the machine weighed the loaded rows against the account's `MAX_PC_BYTES` and refused it `size`.
#[test]
fn wp5b_no_size_refusal_at_the_q4_ceiling() {
    let mut c = new_account();
    allocated();
    let mut atoms = recovery_rows();
    for idx in 0..OVERLAY_SLOTS - 1 {
        let (id, _, s) = aidols(idx);
        atoms.push(row(&id, Val::Venue(Some(Box::new(s)))));
    }
    put(atoms, GEN);
    let live: usize = (0..OVERLAY_SLOTS - 1)
        .map(|i| {
            let (id, _, s) = aidols(i);
            near_sdk::borsh::to_vec(&row(&id, Val::Venue(Some(Box::new(s))))).unwrap().len()
        })
        .sum();
    println!("wp5b no size: the 223 live entries' atoms weigh {live} B");
    assert!(live > 32 * 1_024, "the shape is past the old account-side bound: {live} B");
    let entries: Vec<Value> = (196..OVERLAY_SLOTS).map(|i| aidols(i).1).collect();
    let asked = overlay_page_mask(7);
    let raw = cfg_read(2, &json!({"venues": entries}), json!([]), GEN, asked);
    sync_ctx(T0);
    c.apply_platform_pages(&raw, asked, NEAR);
    let d = synced();
    let new = format!("venues:{}", aidols(OVERLAY_SLOTS - 1).0);
    assert_eq!(refused(&d, &new), None, "{d}");
    assert!(listed(&d, "applied", &new), "{d}");
    assert_eq!(d["applied"].as_array().map_or(0, |a| a.len()), 1, "only the new entry changes: {d}");
    assert_eq!(d["mode"], "full");
}

// ======================= the differential oracle (proof 1) =======================

use crate::platform::parse::{Published, RItem};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Storage = HashMap<Vec<u8>, Vec<u8>>;

fn restore(s: &Storage) {
    near_sdk::mock::with_mocked_blockchain(|b| {
        b.take_storage();
    });
    for (k, v) in s.iter() {
        env::storage_write(k, v);
    }
}

fn snapshot() -> Storage {
    let s = near_sdk::mock::with_mocked_blockchain(|b| b.take_storage());
    restore(&s);
    s
}

/// The reference: today's (9ee00e96f) load-everything path, `try_load_with`, which reads every page index of the
/// generation and every row they list, plus the read's published, skipped, pending and vetoed ids and their parents.
/// It also reads what the tripwires hold every sync to: the restrictions' venues and the parent flag of each
/// published label entry. Loading every index, it rebuilds all 9 indices and the Plach record from the rows.
fn load_all(p: &Published, f: &Facts) -> Result<Records, &'static str> {
    let light = platform::try_load_light()?;
    let venue = |k: &&ItemKey| k.section == S_VENUES;
    let mut extra: Vec<String> = p
        .atoms
        .keys()
        .chain(p.skip.iter())
        .chain(light.pq.items.iter().map(|e| &e.key))
        .chain(light.pv.items.iter())
        .filter(venue)
        .map(|k| k.key.clone())
        .collect();
    extra.extend(p.restrict.iter().filter_map(|x| match &x.item {
        RItem::Venue { id, .. } => Some(id.clone()),
        _ => None,
    }));
    let refs: Vec<&str> = extra.iter().map(String::as_str).collect();
    let mut r = platform::try_load_with(&refs)?;
    // a read that starts a transition and may land it whole names the finished generation's lists (read only by the
    // completing step, so naming them on a read that doesn't complete changes nothing)
    let gen = r.pc.as_ref().map_or(0, |p| p.venue_gen);
    if r.vt.is_none() && crate::platform::machine::pages_gen(p).is_some_and(|g| g > gen) {
        let none = [0; OVERLAY_BITS_BYTES];
        let t =
            Vt { v: RECORD_V1, from: gen, landed: 0, moved: none, off: [0; OVERLAY_SLOTS / 2], plach: none };
        r.old_lists = Some(platform::read_old_lists(&t)?);
    }
    for (k, v) in p.atoms.iter().filter(|(k, _)| k.section == S_VENUES && f.base_index(&k.key).is_none()) {
        if let Val::Venue(Some(s)) = v {
            if crate::platform::dispatch::label_family(s.family) {
                r.flags.insert(k.key.clone(), env::storage_has_key(&rkey(Rk::Flag(&k.key))));
            }
        }
    }
    Ok(r)
}

/// Every stored index and the Plach record equal what the stored rows give, rebuilt from nothing (the maintenance a
/// page-load sync does in part is checked whole).
fn assert_records_true(s: &Storage, case: &str) {
    let pc: Option<Pc> = s.get(K_PC).map(|b| near_sdk::borsh::from_slice(b).unwrap());
    let gen = pc.map_or(0, |p| p.venue_gen);
    let vt = stored_vt(s);
    let mut index: BTreeMap<u8, Vec<(String, Snap)>> = BTreeMap::new();
    let mut old_index: BTreeMap<u8, Vec<(String, Snap)>> = BTreeMap::new();
    let mut bits = [0u8; OVERLAY_BITS_BYTES];
    // W2c: each row as the account reads it (`live_val`): an entry of the generation in flight is listed in that
    // generation's index, as it was written there
    let rows: BTreeMap<String, Val> = s
        .iter()
        .filter(|(k, _)| k.starts_with(K_VROW))
        .map(|(k, v)| {
            let r: VRow = near_sdk::borsh::from_slice(v).unwrap();
            (String::from_utf8(k[2..].to_vec()).unwrap(), live_val(r, gen, || vt.clone()))
        })
        .collect();
    for (id, v) in rows.iter() {
        let from = vt.as_ref().map(|t| t.from);
        match v {
            Val::Old(x) => {
                let i = overlay_page(x.idx.unwrap()) - PG_OVERLAY;
                old_index.entry(i).or_default().push((id.clone(), Snap::of(&Val::Venue(Some(x.clone())))));
                continue;
            }
            Val::Gone(g) if Some(g.gen) == from && g.gen != gen => {
                old_index
                    .entry(overlay_page(g.idx) - PG_OVERLAY)
                    .or_default()
                    .push((id.clone(), Snap::of(v)));
                continue;
            }
            _ => {}
        }
        let i = match v {
            Val::Venue(Some(x)) => Some(x.idx.map_or(BASE_IDX, |i| overlay_page(i) - PG_OVERLAY)),
            Val::Gone(g) if g.gen == gen => Some(overlay_page(g.idx) - PG_OVERLAY),
            Val::Gone(_) => None,
            _ => Some(BASE_IDX),
        };
        if let Some(i) = i {
            // W2b: each index entry carries its row as `["*"]` reads it, in step with the stored row
            index.entry(i).or_default().push((id.clone(), Snap::of(v)));
        }
        if let Val::Venue(Some(x)) = v {
            if let (Some(i), DexKind::Plach) = (x.idx, x.family) {
                bits[i as usize / 8] |= 1 << (i % 8);
            }
        }
    }
    for i in 0..=BASE_IDX {
        let stored = s.get(&rkey(Rk::Index(i, gen))).map(|b| near_sdk::borsh::from_slice::<PIdx>(b).unwrap());
        let want = index.get(&i).cloned();
        let got = stored.filter(|x| i == BASE_IDX || x.gen == gen).map(|x| x.rows);
        assert_eq!(got, want, "{case}: index {i} (ids and their rows) as stored vs the rows");
    }
    // the generation in flight's indices, as stored (never rewritten during the transition), the entries a landed
    // page moved left out; none once it completed
    for i in 0..N_OVERLAY_PAGES as u8 {
        let Some(t) = vt.as_ref() else { break };
        let stored =
            s.get(&rkey(Rk::Index(i, t.from))).map(|b| near_sdk::borsh::from_slice::<PIdx>(b).unwrap());
        let got: Option<Vec<(String, Snap)>> = stored.map(|x| {
            x.rows
                .into_iter()
                .filter(|(_, sn)| !matches!(sn, Snap::Venue { idx: Some(j), .. } if t.moved(*j)))
                .collect()
        });
        let got = got.filter(|r| !r.is_empty());
        assert_eq!(got, old_index.get(&i).cloned(), "{case}: in-flight index {i} as stored vs the rows");
    }
    let stale: Vec<String> = s
        .keys()
        .filter(|k| k.starts_with(K_VIDX) && k.len() == 7)
        .filter(|k| {
            let g = u32::from_le_bytes(k[3..7].try_into().unwrap());
            g != gen && vt.as_ref().is_none_or(|t| t.from != g)
        })
        .map(|k| format!("{k:?}"))
        .collect();
    assert!(stale.is_empty(), "{case}: page indices of a finished generation left stored: {stale:?}");
    let stored = s.get(&rkey(Rk::Plach)).map(|b| near_sdk::borsh::from_slice::<PlachBits>(b).unwrap().bits);
    assert_eq!(
        stored,
        (bits != [0; OVERLAY_BITS_BYTES]).then_some(bits),
        "{case}: the Plach record vs the rows"
    );
}

/// One sync both ways from the same storage: the page-load sync must write exactly the reference's storage and log
/// exactly its events. Returns the page-load sync's logs and leaves its storage in place.
#[allow(clippy::too_many_arguments)]
fn both_ways(
    c: &mut TradingAccount,
    raw: &[u8],
    asked: Option<u32>,
    at: Option<u32>,
    read: u32,
    dep: u128,
    now: u64,
    case: &str,
) -> Vec<String> {
    let created = asked.is_none();
    let s0 = snapshot();
    sync_ctx(now);
    c.apply_config_with(raw, asked, at, dep, created, load_all);
    let (l1, s1) = (get_logs(), snapshot());
    restore(&s0);
    sync_ctx(now);
    c.apply_config_with(raw, asked, at, dep, created, crate::platform::load_for_sync);
    let (l2, s2) = (get_logs(), snapshot());
    let keys: BTreeSet<&Vec<u8>> = s1.keys().chain(s2.keys()).collect();
    // W2c: a venue row is compared as the account reads it (`live_val`): at a transition's completion the reference,
    // which loads every entry in flight, writes each unmoved one as its recovery row, while the page-load sync visits
    // none (each already reads as that row)
    let row = |s: &Storage, k: &Vec<u8>| -> Option<Val> {
        let r: VRow = near_sdk::borsh::from_slice(s.get(k)?).unwrap();
        let gen = s.get(K_PC).map_or(0, |b| near_sdk::borsh::from_slice::<Pc>(b).unwrap().venue_gen);
        Some(live_val(r, gen, || stored_vt(s)))
    };
    let diff: Vec<String> = keys
        .into_iter()
        .filter(|k| s1.get(*k) != s2.get(*k))
        .filter(|k| !k.starts_with(K_VROW) || row(&s1, k) != row(&s2, k))
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect();
    assert!(
        diff.is_empty(),
        "{case}: storage differs at {diff:?}\nreference logs {l1:?}\npage-load logs {l2:?}"
    );
    assert_eq!(l1.len(), l2.len(), "{case}: events differ\nreference {l1:?}\npage-load {l2:?}");
    for (a, b) in l1.iter().zip(l2.iter()) {
        if a.contains("\"config_synced\"") {
            same_synced(a, b, &s0, &s2, read, case);
        } else {
            assert_eq!(a, b, "{case}: events differ");
        }
    }
    assert_records_true(&s2, case);
    l2
}

/// W2b (CTO 24 Nov 16:33Z): `update_order(["*"])`'s rule over the rows the page indices carry (`Dispatch::snapshot`)
/// equals the same rule over every row read by id, on the same `px` / `po` and flags, for an order of `ti` / `to`; a
/// refusal (an overlapped token on the strict reader) is the same refusal. Returns the snapshot's length.
fn same_wildcard(c: &TradingAccount, now: u64, ti: &str, to: &str, case: &str) -> usize {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    let msg = |e: Box<dyn std::any::Any + Send>| {
        e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
    };
    let (ti, to) = (a(ti), a(to));
    sync_ctx(now);
    let full =
        catch_unwind(AssertUnwindSafe(|| crate::update::wildcard(&c.dispatch(now), &ti, &to))).map_err(msg);
    let snap =
        catch_unwind(AssertUnwindSafe(|| crate::update::wildcard(&c.dispatch(now).snapshot(), &ti, &to)))
            .map_err(msg);
    assert_eq!(snap, full, "{case}: [\"*\"] over the indices vs over the rows, tokens {ti} / {to}");
    snap.map_or(0, |s| s.len())
}

/// The oracle's order tokens beside its world's ids: base venues, a label's token two labels deep, a top-level id.
const VENUE_IDS: [&str; 8] = [
    "near",
    "v2.ref-finance.near",
    "dex.intear.near",
    "t0.f0.near",
    "x.t1.f1.near",
    "f1.near",
    "p0.near",
    "pl2.near",
];

/// The 9 page indices' bytes as stored.
fn index_bytes() -> Vec<Option<Vec<u8>>> {
    (0..=BASE_IDX).map(|i| env::storage_read(&rkey(Rk::Index(i, 0)))).collect()
}

/// The transition in flight as stored (W2c).
fn stored_vt(s: &Storage) -> Option<Vt> {
    s.get(&rkey(Rk::Vt)).map(|b| near_sdk::borsh::from_slice(b).unwrap())
}

/// A venue flag's gate at table index `i` in `px` + `po` as stored (`Effective::compose`'s rule, written out again
/// here): 2 forced on by the owner's allow-override, 1 the row's flag passes, 0 switched off. W2c: an index of the
/// generation in flight (`Vt::index`) is its slot there (`OLD_SLOT0 + idx`, its flags `Vt::off`).
fn gate(s: &Storage, i: usize, f: usize) -> u8 {
    let px: Px = s.get(K_PX).map_or(Px::empty(0), |b| near_sdk::borsh::from_slice(b).unwrap());
    let po: Po = s.get(K_PO).map_or(Po::default(), |b| near_sdk::borsh::from_slice(b).unwrap());
    let (slot, off) = match stored_vt(s).and_then(|t| t.idx_of(i).map(|j| (t, j))) {
        Some((t, j)) => (OLD_SLOT0 + j as usize, t.venue_off(j as usize, f)),
        None => (i, px.venue_off(i, f)),
    };
    match po.venue(slot) {
        OVR_OWNER_ON => 2,
        OVR_OWNER_OFF | OVR_DEVICE_OFF if f == VF_ENABLED => 0,
        _ => (!off) as u8,
    }
}

/// `config_synced` of the page-load sync against the reference's (CTO ruling 24 Nov 15:42Z): every field the same but
/// the venue switch lists. Those: each switch the reference names by id is named by id the same, or (a venue on an
/// overlay page the sync didn't read, its row not loaded) by its table index in `venues_gate_idx`
/// with at least its flags; every index named that way is on a page not read and its gates moved that way between
/// the storage before and after.
fn same_synced(a: &str, b: &str, s0: &Storage, s2: &Storage, read: u32, case: &str) {
    let parse = |l: &str| -> Value {
        near_sdk::serde_json::from_str::<Value>(l.trim_start_matches("EVENT_JSON:")).unwrap()["data"].clone()
    };
    let (mut x, mut y) = (parse(a), parse(b));
    const LISTS: [&str; 3] = ["venues_off", "venues_on", "venues_gate_idx"];
    let take = |v: &mut Value| -> Vec<Value> {
        LISTS.iter().map(|k| v.as_object_mut().unwrap().remove(*k).unwrap_or(Value::Null)).collect()
    };
    let (lx, ly) = (take(&mut x), take(&mut y));
    assert_eq!(x, y, "{case}: config_synced differs outside the venue lists\nreference {a}\npage-load {b}");
    if x["truncated"] == true {
        return;
    }
    let strs = |v: &Value| -> Vec<String> {
        v.as_array().map_or(vec![], |a| a.iter().map(|e| e.as_str().unwrap().to_string()).collect())
    };
    let gen =
        |s: &Storage| s.get(K_PC).map_or(0, |b| near_sdk::borsh::from_slice::<Pc>(b).unwrap().venue_gen);
    let index_of = |id: &str| -> Option<usize> {
        [s2, s0].iter().find_map(|s| {
            let r: VRow = near_sdk::borsh::from_slice(s.get(&rkey(Rk::Row(id)))?).unwrap();
            let vt = stored_vt(s);
            match live_val(r, gen(s), || vt.clone()) {
                Val::Venue(Some(v)) => v.idx.map(|i| BASE_SLOTS + i as usize),
                Val::Old(v) => v.idx.map(|i| vt.as_ref().unwrap().index(i)),
                Val::Gone(g) if g.gen == gen(s) => Some(BASE_SLOTS + g.idx as usize),
                _ => None,
            }
        })
    };
    // W2c: the rows a completing landing turns into recovery rows are named in `applied` (no row is visited), the
    // transition in flight before it or started by the same read (which lands every page)
    let completed = |id: &str| -> bool {
        (stored_vt(s0).is_some() || gen(s0) != gen(s2))
            && stored_vt(s2).is_none()
            && y["applied"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(&format!("venues:{id}"))))
    };
    // CTO 24 Nov 19:00Z: by index, each moved flag with its new gate (`venues_gate_idx`, `<index>:<flag>=<gate>`)
    assert!(strs(&lx[2]).is_empty(), "{case}: the load-everything sync names no index");
    let pi = strs(&ly[2]);
    let idx: BTreeMap<usize, Vec<(String, u8)>> = pi
        .iter()
        .map(|e| {
            let (i, f) = e.split_once(':').unwrap();
            let flags =
                f.split('+').map(|x| x.split_once('=').unwrap()).map(|(f, g)| (f.into(), g.parse().unwrap()));
            (i.parse().unwrap(), flags.collect())
        })
        .collect();
    for (i, flags) in idx.iter() {
        // an index of the generation in flight is on no page of the read (UNR-D-23: restrict_only clears page asks)
        if *i < VENUE_SLOTS && y["mode"] != "restrict_only" {
            let page = overlay_page((i - BASE_SLOTS) as u8);
            assert!(read & (1 << page) == 0, "{case}: index {i} named by index on a page the sync read");
        }
        // a transition this sync started: the index in flight was the current space's before it
        let i0 = match (stored_vt(s0), stored_vt(s2)) {
            (None, Some(t)) => t.idx_of(*i).map_or(*i, |j| BASE_SLOTS + j as usize),
            _ => *i,
        };
        for (f, g) in flags {
            let fl = VENUE_FLAG_NAMES.iter().position(|n| n == f).unwrap();
            let (g0, g2) = (gate(s0, i0, fl), gate(s2, *i, fl));
            assert!(g2 == *g && g0 != g2, "{case}: index {i} {f}={g}: gate {g0} -> {g2}");
        }
    }
    for (dir, by_id) in [(0usize, 0usize), (1, 1)] {
        let (rx, py) = (strs(&lx[by_id]), strs(&ly[by_id]));
        for e in py.iter() {
            assert!(rx.contains(e), "{case}: {e} named by id, not by the reference {rx:?}");
        }
        for e in strs(&ly[0]).iter().chain(strs(&ly[1]).iter()) {
            let id = e.split_once(':').unwrap().0;
            let i = index_of(id);
            assert!(
                i.is_none_or(|i| !idx.contains_key(&i)),
                "{case}: {e} (a row the sync loaded) named by index too"
            );
        }
        for e in rx.iter().filter(|e| !py.contains(e)) {
            let (id, flags) = e.split_once(':').unwrap();
            if dir == 0 && completed(id) {
                COMPLETIONS_NAMED.with(|c| c.set(c.get() + 1));
                continue;
            }
            let i = index_of(id).unwrap_or_else(|| panic!("{case}: {e} left out with no index"));
            let named =
                idx.get(&i).unwrap_or_else(|| panic!("{case}: {e} (index {i}) named neither way: {pi:?}"));
            // the reference's switch-off is a gate that went to 0; its switch-on one that left 0
            for f in flags.split('+') {
                let g = named.iter().find(|(n, _)| n == f).map(|(_, g)| *g);
                let fits = g.is_some_and(|g| if dir == 0 { g == 0 } else { g > 0 });
                assert!(
                    fits,
                    "{case}: {e}'s {f} not in index {i}'s {named:?} as a gate {}",
                    ["0", ">0"][dir]
                );
            }
        }
    }
}

const VENUE_FLAG_NAMES: [&str; 4] = ["enabled", "orderable", "chain_leg", "relayer"];

thread_local! {
    /// W2c: the reference's switch-offs a completing landing names in `applied` instead (`same_synced`).
    static COMPLETIONS_NAMED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The factory's config as the oracle evolves it: the overlay listing of the generation (index -> entry), the
/// relayer additions (slot -> key), the restrictions, a base patch and the fee.
struct World {
    gen: u32,
    seq: u64,
    entries: BTreeMap<u8, Value>,
    next_idx: usize,
    keys: BTreeMap<u8, String>,
    next_slot: usize,
    restrict: Vec<Value>,
    base_off: bool,
    fee: u64,
    moved: usize,
    /// W2c: each past generation's sections as it left them (the factory's frozen overlay pages).
    frozen: BTreeMap<u32, Value>,
    /// Forced first steps: `t` lists the exact `t0.f0.near`, `b` bumps the generation without it (it stays as a
    /// recovery row), `f` lists the label `f0.near` over it.
    plan: Vec<u8>,
}

/// The ids the oracle lists: exact pools, label factories, exact ids one label under them, Plach venues.
fn draw_entry(rnd: &mut dyn FnMut(usize) -> usize, idx: usize) -> Value {
    match rnd(7) {
        0 => json!({"id": format!("p{}.near", rnd(6)), "idx": idx, "family": "RheaClassic"}),
        1 | 2 => {
            let fam = if rnd(2) == 0 { json!("ShardsToken") } else { json!({"TokenCurve": "Umbra"}) };
            json!({"id": format!("f{}.near", rnd(2)), "idx": idx, "family": fam})
        }
        3 | 4 => json!({"id": format!("t{}.f{}.near", rnd(2), rnd(2)), "idx": idx, "family": "RheaClassic"}),
        _ => json!({"id": format!("pl{}.near", rnd(4)), "idx": idx, "family": "Plach"}),
    }
}

impl World {
    fn sections(&self) -> Value {
        let mut venues: Vec<Value> = self.entries.values().cloned().collect();
        if self.base_off {
            venues.push(json!({"id": "v2.ref-finance.near", "enabled": false}));
        }
        let keys: Vec<Value> = self.keys.iter().map(|(i, k)| json!({"idx": i, "key": k})).collect();
        json!({"venues": venues, "relayer": {"keys": keys}, "fee": {"fee_bps": self.fee}})
    }

    fn step(&mut self, rnd: &mut dyn FnMut(usize) -> usize) {
        self.seq += 1;
        if let Some(a) = self.plan.pop() {
            let at = self.next_idx.min(OVERLAY_SLOTS - 1);
            match a {
                b't' => {
                    self.entries
                        .insert(at as u8, json!({"id": "t0.f0.near", "idx": at, "family": "RheaClassic"}));
                }
                b'f' => {
                    self.entries
                        .insert(at as u8, json!({"id": "f0.near", "idx": at, "family": "ShardsToken"}));
                }
                _ => {
                    self.entries.retain(|_, e| e["id"].as_str().is_some_and(|id| !id.contains(".f")));
                    self.frozen.insert(self.gen, self.sections());
                    self.gen += 1;
                    let kept: Vec<Value> = std::mem::take(&mut self.entries).into_values().collect();
                    self.next_idx = 0;
                    for mut e in kept {
                        e["idx"] = json!(self.next_idx);
                        self.entries.insert(self.next_idx as u8, e);
                        self.next_idx += 1 + rnd(40);
                    }
                }
            }
            self.next_idx += 1 + rnd(40);
            return;
        }
        for _ in 0..rnd(4) {
            match rnd(10) {
                // a new entry at the factory's next index (append-only within a generation)
                0..=3 if self.next_idx < OVERLAY_SLOTS => {
                    let e = draw_entry(rnd, self.next_idx);
                    let id = e["id"].clone();
                    if !self.entries.values().any(|x| x["id"] == id) {
                        self.entries.insert(self.next_idx as u8, e);
                    }
                    self.next_idx += 1 + rnd(40);
                }
                // an entry removed (its index never reused in the generation)
                4 if !self.entries.is_empty() => {
                    let i = *self.entries.keys().nth(rnd(self.entries.len())).unwrap();
                    self.entries.remove(&i);
                }
                // a new generation: a subset kept at new indices
                5 => {
                    self.frozen.insert(self.gen, self.sections());
                    self.gen += 1;
                    let kept: Vec<Value> = self.entries.values().filter(|_| rnd(3) != 0).cloned().collect();
                    self.entries.clear();
                    self.next_idx = 0;
                    for mut e in kept {
                        e["idx"] = json!(self.next_idx);
                        self.entries.insert(self.next_idx as u8, e);
                        self.next_idx += 1 + rnd(40);
                    }
                    self.keys = self
                        .keys
                        .values()
                        .filter(|_| rnd(2) == 0)
                        .cloned()
                        .enumerate()
                        .map(|(n, k)| ((COMPILED_KEY_SLOTS + n * 37) as u8, k))
                        .collect();
                    self.next_slot = COMPILED_KEY_SLOTS + self.keys.len() * 37;
                }
                6 if self.next_slot < KEY_SLOTS => {
                    let k = super::v170_config::key(1 + rnd(30) as u8);
                    if !self.keys.values().any(|x| *x == k) {
                        self.keys.insert(self.next_slot as u8, k);
                    }
                    self.next_slot += 1 + rnd(60);
                }
                7 => self.base_off = !self.base_off,
                8 => self.fee = if self.fee == 100 { 80 } else { 100 },
                // a factory that moves a listed id to another index of the same generation (never by design; a
                // hostile or broken factory): the account applies it like any entry
                9 if !self.entries.is_empty() && self.next_idx < OVERLAY_SLOTS => {
                    let i = *self.entries.keys().nth(rnd(self.entries.len())).unwrap();
                    let mut e = self.entries.remove(&i).unwrap();
                    e["idx"] = json!(self.next_idx);
                    self.entries.insert(self.next_idx as u8, e);
                    self.next_idx += 1 + rnd(40);
                    self.moved += 1;
                }
                _ => {}
            }
        }
        // the restriction set, drawn whole each time (a lift is an item no longer there)
        self.restrict.clear();
        for _ in 0..rnd(4) {
            let at = (self.seq - rnd(self.seq as usize) as u64).max(1).to_string();
            let r = match rnd(5) {
                0 => {
                    let progs: Vec<String> = (0..rnd(12)).map(|i| format!("prog{i}")).collect();
                    json!({"at": at, "venues": {"id": format!("pl{}.near", rnd(4)), "programs_removed": progs}})
                }
                1 => {
                    let slot = COMPILED_KEY_SLOTS + rnd(KEY_SLOTS - COMPILED_KEY_SLOTS);
                    let key = super::v170_config::key(1 + rnd(30) as u8);
                    json!({"at": at, "relayer": {"key": key, "idx": slot, "refused": true, "gen": self.gen}})
                }
                _ => {
                    let id = match rnd(4) {
                        0 => format!("p{}.near", rnd(6)),
                        1 => format!("f{}.near", rnd(2)),
                        2 => format!("t{}.f{}.near", rnd(2), rnd(2)),
                        _ => format!("pl{}.near", rnd(4)),
                    };
                    let mut body = json!({"id": id});
                    body[["enabled", "orderable", "chain_leg", "relayer"][rnd(4)]] = json!(false);
                    json!({"at": at, "venues": body})
                }
            };
            self.restrict.push(r);
        }
    }

    /// The factory's answer to the account's read of `asked` (`get_platform_pages_gen`, W2c): the overlay pages at the
    /// generation the account asks (its transition's while one is in flight, frozen once the world moved past it), the
    /// rest current. Returns the read, the generation asked, and whether its overlay pages were served frozen.
    fn read(&self, asked: u32) -> (Vec<u8>, Option<u32>, bool) {
        let vt: Option<Vt> = platform::read(K_VT).unwrap();
        let at = vt.map(|_| platform::try_load_light().unwrap().pc.map_or(0, |p| p.venue_gen));
        let g = at.unwrap_or(self.gen);
        let cur = cfg_read(self.seq, &self.sections(), json!(self.restrict), self.gen, asked);
        let mut v: Value = near_sdk::serde_json::from_slice(&cur).unwrap();
        v["venue_gen"] = json!(self.gen);
        if g != self.gen {
            let old = cfg_read(self.seq, &self.frozen[&g], json!(self.restrict), g, asked & OVERLAY_PAGES);
            let o: Value = near_sdk::serde_json::from_slice(&old).unwrap();
            for (k, x) in o["pages"].as_object().unwrap() {
                v["pages"][k] = x.clone();
            }
        }
        (v.to_string().into_bytes(), at, g != self.gen)
    }

    /// A random page subset: none, one overlay page, several, or every page (a generation read whole or in part).
    fn asked(&self, rnd: &mut dyn FnMut(usize) -> usize) -> u32 {
        match rnd(6) {
            0 => 0,
            1 => 1 << (PG_OVERLAY + rnd(N_OVERLAY_PAGES) as u8),
            2 => ALL_PAGES,
            3 => OVERLAY_PAGES | RELAYER_PAGES | (1 << PG_VENUES),
            _ => (0..N_PAGES).filter(|_| rnd(3) == 0).fold(0, |m, p| m | 1 << p),
        }
    }
}

/// Proof 1 (the gate): over random reachable configs, reached through the syncs themselves (base patches, overlay
/// entries across pages, removals, recovery rows across generation bumps, label families, exact ids under a label
/// parent, a pending fee raise, vetoes, owner overrides, restrictions naming venues on pages a read leaves out,
/// relayer additions and refusals, Plach rows with program removals past the overlay's 8 slots) and random page
/// subsets (none, one, several, all; generation bumps read whole and in part; init's read), the page-load sync writes
/// exactly the storage the load-everything sync writes, every key and value, and logs the same events; and every
/// stored index and the Plach record are what the stored rows give.
#[test]
fn wp5b_page_load_sync_equals_the_load_all_sync() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let (mut syncs, mut bumps, mut overflow, mut lifted, mut gone_named, mut label_old, mut moved) =
        (0, 0, 0, 0, 0, 0, 0);
    let (mut snapshots, mut listed_w) = (0, 0);
    let (mut started, mut landed, mut completed, mut served_frozen) = (0, 0, 0, 0);
    for case in 0..60 {
        let mut c = new_account();
        allocated();
        let mut w = World {
            gen: 0,
            seq: 0,
            entries: BTreeMap::new(),
            next_idx: rnd(30),
            keys: BTreeMap::new(),
            next_slot: COMPILED_KEY_SLOTS,
            restrict: vec![],
            base_off: false,
            fee: 100,
            moved: 0,
            frozen: BTreeMap::new(),
            plan: if case % 3 == 0 { b"fbt".to_vec() } else { vec![] },
        };
        let mut now = T0;
        for step in 0..10 {
            let gen0 = w.gen;
            // the forced `t` and `b` steps read every page (an exact entry applied, then a whole generation bump)
            let whole = w.plan.len() >= 2;
            w.step(&mut rnd);
            // an hour, or past the 72 h window (a pending widening matures)
            now += [1, 1, 1, 80][rnd(4)] * 3_600 * 1_000_000_000;
            // a listed label entry whose exact id one label under it is an older generation's recovery row (only
            // the parent flag finds it)
            label_old += w.entries.values().any(|e| {
                let id = e["id"].as_str().unwrap();
                id.starts_with('f')
                    && (0..2).any(|t| {
                        platform::read_row(&format!("t{t}.{id}"))
                            .ok()
                            .flatten()
                            .is_some_and(|v| matches!(v, Val::Gone(g) if g.gen < w.gen))
                    })
            }) as usize;
            let name = format!("case {case} step {step}");
            // init's read on a fresh account (its config deposit), then the sync doors
            let asked = if whole { ALL_PAGES } else { w.asked(&mut rnd) };
            let (raw, at, frozen) = w.read(asked);
            let dep = [NEAR, NEAR, NEAR, 0, NEAR / 1_000][rnd(5)];
            let vt0 = in_flight();
            let logs = both_ways(
                &mut c,
                &raw,
                (step > 0 || rnd(2) == 0).then_some(asked),
                at,
                asked,
                dep,
                now,
                &name,
            );
            let vt2 = in_flight();
            started += (vt0.is_none() && vt2.is_some()) as usize;
            // a page landing on a transition in flight: one that leaves it in flight, or its last (which completes it)
            landed +=
                (vt0.as_ref().is_some_and(|a| vt2.as_ref().is_none_or(|b| b.landed != a.landed))) as usize;
            completed += (vt0.is_some()
                && vt2.as_ref().is_none_or(|b| Some(b.from) != vt0.as_ref().map(|a| a.from)))
                as usize;
            served_frozen += (frozen && asked & OVERLAY_PAGES != 0) as usize;
            syncs += 1;
            // W2b: the index-carried ["*"] equals the rule over the rows, tokens drawn from this world's ids
            let ids: Vec<String> =
                w.entries.values().map(|e| e["id"].as_str().unwrap().to_string()).collect();
            let pick = |r: usize| -> String {
                match r % 4 {
                    0 => "wrap.near".to_string(),
                    1 if !ids.is_empty() => ids[r / 4 % ids.len()].clone(),
                    2 if !ids.is_empty() => format!("t{}.{}", r % 2, ids[r / 4 % ids.len()]),
                    _ => VENUE_IDS[r / 4 % VENUE_IDS.len()].to_string(),
                }
            };
            for _ in 0..2 {
                let (ti, to) = (pick(rnd(1_000)), pick(rnd(1_000)));
                snapshots += 1;
                listed_w += same_wildcard(&c, now, &ti, &to, &name);
            }
            bumps += (w.gen != gen0) as usize;
            overflow += logs.iter().any(|l| l.contains("venues_off\":[\"pl")) as usize;
            lifted += logs.iter().any(|l| l.contains("venues_on\":[\"")) as usize;
            gone_named += w.restrict.iter().any(|r| {
                r["venues"]["id"].as_str().is_some_and(|id| {
                    platform::read_row(id).ok().flatten().is_some_and(|v| matches!(v, Val::Gone(_)))
                })
            }) as usize;
            // between syncs: an owner veto or an owner allow-override, through their own doors
            match rnd(8) {
                0 => {
                    sync_ctx(now);
                    let id = draw_entry(&mut rnd, 0)["id"].as_str().unwrap().to_string();
                    crate::platform::controls::veto(Some(vec![format!("venues:{id}")]), None, "owner");
                }
                1 => {
                    sync_ctx(now);
                    let rows = c.get_effective_venues();
                    if let Some(r) = rows.iter().find(|r| r.index >= BASE_SLOTS as u16 && !r.removed) {
                        c.venue_override(
                            r.id.clone(),
                            crate::platform::controls::OverrideState::Enabled,
                            Some(U64(w.seq)),
                        );
                    }
                }
                _ => {}
            }
            // the doors write `po` / `pv` only: no index changes, and ["*"] still equals the rule over the rows
            listed_w += same_wildcard(&c, now, "wrap.near", "near", &format!("{name} after the doors"));
        }
        moved += w.moved;
    }
    println!(
        "wp5b sync oracle: {syncs} syncs compared, {bumps} generation bumps, {overflow} with Plach rows switched \
         off, {lifted} with venues switched back on, {gone_named} naming a recovery row, {label_old} listing a label over an older generation's \
         recovery row, {moved} ids moved within a generation; W2b: {snapshots} [\"*\"] snapshots compared ({listed_w} ids)"
    );
    assert!(
        bumps > 20 && overflow > 5 && lifted > 5 && label_old > 5 && moved > 5 && listed_w > 1_000,
        "the draws reach the cases"
    );
    let named = COMPLETIONS_NAMED.with(|c| c.get());
    println!(
        "W2c sync oracle: {started} transitions started, {landed} landings, {completed} completed, {served_frozen} \
         reads served frozen, {named} completion switch-offs named in applied"
    );
    assert!(
        started > 10 && landed > 10 && completed > 5 && served_frozen > 0,
        "the draws reach the transitions"
    );
}

// ======================= named rows (proof 2) =======================

/// The venue `id` is named in the sync's `venues_off` list (as `id:flag+flag`).
fn went_off(d: &Value, id: &str) -> bool {
    d["venues_off"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x.as_str().is_some_and(|x| x.starts_with(&format!("{id}:")))))
}

fn effective(c: &TradingAccount, id: &str) -> Option<crate::platform::EffectiveVenueView> {
    c.get_effective_venues().into_iter().find(|v| v.id.as_str() == id)
}

/// A full sync of every page at generation `gen`.
fn sync_all(c: &mut TradingAccount, seq: u64, sections: Value, restrict: Value, gen: u32) -> Value {
    sync_ctx(T0 + seq);
    c.apply_platform_pages(&super::v170_config::cfg_gen(seq, sections, restrict, gen), ALL_PAGES, NEAR);
    synced()
}

/// A sync of no page (`pages: []`): the restrictions read alone.
fn sync_none(c: &mut TradingAccount, seq: u64, restrict: Value) -> Value {
    sync_ctx(T0 + seq);
    c.apply_platform_pages(&cfg_read(seq, &json!({}), restrict, 0, 0), 0, NEAR);
    synced()
}

/// Proof 2 (a): a `pages: []` sync applies a venue-off restriction on an overlay venue of a page it doesn't read, and
/// a key refusal of a relayer key whose addition sits on a page it doesn't read. Guard at 9ee00e96f (it loaded every
/// page's rows); the mutant that drops the restrictions' ids from the load set turns it red (`unknown_venue`).
#[test]
fn wp5b_restrict_only_sync_reaches_unread_pages() {
    let mut c = new_account();
    allocated();
    let key = super::v170_config::key(5);
    let s = json!({"venues": [rhea_entry("far.near", 200)], "relayer": {"keys": [{"idx": 150, "key": key}]}});
    let d = sync_all(&mut c, 1, s, json!([]), 0);
    assert!(listed(&d, "applied", "venues:far.near"), "{d}");
    let r = json!([{"at": "2", "venues": {"id": "far.near", "enabled": false}},
                   {"at": "2", "relayer": {"key": key, "idx": 150, "refused": true}}]);
    let d = sync_none(&mut c, 2, r);
    assert!(d["refused"].as_array().unwrap().is_empty(), "{d}");
    assert!(went_off(&d, "far.near"), "{d}");
    assert!(!effective(&c, "far.near").unwrap().enabled, "the venue is off");
    assert!(c.get_platform_state().restrictions.keys_refused.contains(&150), "the key's slot is refused");
}

/// Proof 2 (b), W2c (CTO rulings 24 Nov 20:27Z, 21:14Z): a read of one overlay page at generation + 1, while this
/// generation's entries sit on pages it doesn't read, lands that page alone: the transition starts (`Rk::Vt`), the new
/// entry is listed, and the entry of the old generation on an unread page stays live, unmoved. Before (9ee00e96f to
/// 8e2c2145a) it was `gen_partial`: nothing moved until one read carried all 8 pages.
#[test]
fn wp5b_one_page_at_a_new_generation_lands_alone() {
    let mut c = new_account();
    allocated();
    let d = sync_all(&mut c, 1, json!({"venues": [rhea_entry("held.near", 100)]}), json!([]), 0);
    assert!(listed(&d, "applied", "venues:held.near"), "{d}");
    let asked = overlay_page_mask(0);
    let raw = cfg_read(2, &json!({"venues": [rhea_entry("new.near", 0)]}), json!([]), 1, asked);
    sync_ctx(T0 + 2);
    c.apply_platform_pages(&raw, asked, NEAR);
    let d = synced();
    assert_eq!(refused(&d, "venues:0"), None, "{d}");
    assert!(listed(&d, "applied", "venues:new.near"), "{d}");
    assert_eq!(c.get_platform_state().venue_gen, 1);
    assert_eq!(in_flight().map(|t| (t.from, t.landed)), Some((0, 1)));
    assert!(effective(&c, "new.near").unwrap().enabled && effective(&c, "held.near").unwrap().enabled);
}

/// Proof 2 (c): a Plach program removal that overflows the overlay's 8 slots switches off every Plach venue, the
/// overlay rows on pages the sync doesn't read included (`Rk::Plach`), and names them. Guard at 9ee00e96f; the mutant
/// that drops the Plach record leaves them on (red).
#[test]
fn wp5b_program_removal_overflow_reaches_unread_pages() {
    let mut c = new_account();
    allocated();
    let e = json!({"id": "plx.near", "idx": 150, "family": "Plach"});
    let d = sync_all(&mut c, 1, json!({"venues": [e]}), json!([]), 0);
    assert!(listed(&d, "applied", "venues:plx.near"), "{d}");
    let progs: Vec<String> = (0..9).map(|i| format!("prog{i}")).collect();
    let d = sync_none(
        &mut c,
        2,
        json!([{"at": "2", "venues": {"id": "dex.intear.near", "programs_removed": progs}}]),
    );
    assert!(listed(&d, "venues_gate_idx", "182:enabled=0"), "named by index (CTO ruling 24 Nov 15:42Z): {d}");
    assert!(!effective(&c, "plx.near").unwrap().enabled, "the unread page's Plach row is off");
    assert!(!effective(&c, "dex.intear.near").unwrap().enabled, "the base Plach venue is off");
}

/// Proof 2 (d): a new label entry over an older generation's exact recovery row one label under it is refused
/// `overlap` (the parent flag, `machine.rs` `overlaps_older`): its id is in no index of this generation, so only the
/// flag finds it. Red at 9ee00e96f (the label entry applied); the mutant that reads the flag as absent turns it red.
#[test]
fn wp5b_label_entry_over_an_older_generation_recovery_row_is_refused() {
    let mut c = new_account();
    allocated();
    let d = sync_all(&mut c, 1, json!({"venues": [rhea_entry("t.fac.near", 0)]}), json!([]), 0);
    assert!(listed(&d, "applied", "venues:t.fac.near"), "{d}");
    // generation 1, read whole, lists another pool only: the row stays as a recovery row of generation 0
    sync_all(&mut c, 2, json!({"venues": [rhea_entry("other.near", 0)]}), json!([]), 1);
    assert_eq!(c.get_platform_state().venue_gen, 1);
    assert!(matches!(platform::read_row("t.fac.near").unwrap(), Some(Val::Gone(g)) if g.gen == 0));
    let e = json!({"id": "fac.near", "idx": 1, "family": "ShardsToken"});
    let d = sync_all(&mut c, 3, json!({"venues": [rhea_entry("other.near", 0), e]}), json!([]), 1);
    assert_eq!(refused(&d, "venues:fac.near").as_deref(), Some("overlap"), "{d}");
    assert!(effective(&c, "fac.near").is_none());
}

/// CTO ruling 24 Nov 15:42Z (W2): a `pages: []` sync whose Plach program removal overflows switches off the Plach
/// venue on overlay page 5, which it doesn't load: `config_synced` names it by table index (`venues_gate_idx`,
/// `182:enabled=0`, 32 + 150: gate 0), never by id, and the sync reads none of that page's rows or its index (the `vr` / `vi`
/// keys the platform's readers read, `platform::reads_take`). Its lift names its gate back at 1 the same way. Red at
/// 0437904ed: the sync read page 5 whole (`with_pages`) to name `plx.near` by id.
#[test]
fn wp5b_switch_on_an_unread_page_is_named_by_index() {
    let mut c = new_account();
    allocated();
    let e = json!({"id": "plx.near", "idx": 150, "family": "Plach"});
    let d = sync_all(&mut c, 1, json!({"venues": [e]}), json!([]), 0);
    assert!(listed(&d, "applied", "venues:plx.near"), "{d}");
    let page5 = |read: &[Vec<u8>]| {
        read.iter().any(|k| *k == rkey(Rk::Row("plx.near")) || *k == rkey(Rk::Index(5, 0)))
    };
    let progs: Vec<String> = (0..9).map(|i| format!("prog{i}")).collect();
    platform::reads_take();
    let d = sync_none(
        &mut c,
        2,
        json!([{"at": "2", "venues": {"id": "dex.intear.near", "programs_removed": progs}}]),
    );
    let read = platform::reads_take();
    assert!(listed(&d, "venues_gate_idx", "182:enabled=0"), "{d}");
    assert!(!went_off(&d, "plx.near"), "named by index, not by id: {d}");
    assert!(went_off(&d, "dex.intear.near"), "the base Plach venue by id: {d}");
    assert!(!page5(&read), "page 5 read: {read:?}");
    assert!(!effective(&c, "plx.near").unwrap().enabled, "the unread page's Plach row is off");
    // the lift: nothing restricted, page 5 still unread
    platform::reads_take();
    let d = sync_none(&mut c, 3, json!([]));
    let read = platform::reads_take();
    assert!(listed(&d, "venues_gate_idx", "182:enabled=1"), "{d}");
    assert!(!page5(&read), "page 5 read: {read:?}");
    assert!(effective(&c, "plx.near").unwrap().enabled);
}

/// W2b (CTO 24 Nov 16:33Z, review point b): the page indices carry each row as `["*"]` reads it, and the dynamic gates
/// stay live. A restriction, its lift, an owner's switch-off and its clearing, a device's switch-off and its clearing,
/// and a Plach program removal that overflows and its lift each change `["*"]`'s snapshot (the venue leaves, then
/// comes back) with no index write: the 9 indices' bytes are the same before and after, and the snapshot over the
/// indices equals the rule over every row read by id at each step. A snapshot that carried the composed flags (the
/// gates baked in at the index's write) is red here.
#[test]
fn wp5b_wildcard_snapshot_follows_each_disable_and_its_lift_with_no_index_write() {
    let mut c = new_account();
    allocated();
    let s = json!({"venues": [rhea_entry("far.near", 200), rhea_entry("own.near", 10),
        {"id": "plx.near", "idx": 150, "family": "Plach"}]});
    let d = sync_all(&mut c, 1, s, json!([]), 0);
    assert!(listed(&d, "applied", "venues:far.near") && listed(&d, "applied", "venues:plx.near"), "{d}");
    let has = |c: &TradingAccount, step: &str, id: &str| -> bool {
        same_wildcard(c, T0 + 50, "wrap.near", "near", step);
        sync_ctx(T0 + 50);
        let s = crate::update::wildcard(&c.dispatch(T0 + 50).snapshot(), &a("wrap.near"), &a("near"));
        s.iter().any(|v| v.as_str() == id)
    };
    for id in ["far.near", "own.near", "plx.near"] {
        assert!(has(&c, "start", id), "{id} listed at the start");
    }
    let idx = index_bytes();
    let progs: Vec<String> = (0..9).map(|i| format!("prog{i}")).collect();
    // a restriction on far.near (page 7, not read), then its lift
    sync_none(&mut c, 2, json!([{"at": "2", "venues": {"id": "far.near", "enabled": false}}]));
    assert!(!has(&c, "restriction", "far.near") && has(&c, "restriction", "own.near"));
    assert_eq!(index_bytes(), idx, "a restriction writes no index");
    sync_none(&mut c, 3, json!([]));
    assert!(has(&c, "lift", "far.near"));
    assert_eq!(index_bytes(), idx, "a lift writes no index");
    // the owner's switch-off of own.near, then back to the platform's
    sync_ctx(T0 + 4);
    c.venue_override(a("own.near"), crate::platform::controls::OverrideState::Disabled, None);
    assert!(!has(&c, "owner off", "own.near"));
    sync_ctx(T0 + 5);
    c.venue_override(a("own.near"), crate::platform::controls::OverrideState::Platform, None);
    assert!(has(&c, "owner cleared", "own.near"));
    assert_eq!(index_bytes(), idx, "an owner override writes no index");
    // the device's switch-off of own.near, then its clearing
    sync_ctx(T0 + 6);
    c.device_control(Op::DisableVenue { id: a("own.near"), off: true });
    assert!(!has(&c, "device off", "own.near"));
    sync_ctx(T0 + 7);
    c.device_control(Op::DisableVenue { id: a("own.near"), off: false });
    assert!(has(&c, "device cleared", "own.near"));
    assert_eq!(index_bytes(), idx, "a device switch-off writes no index");
    // a Plach program removal that overflows (plx.near on page 5, not read), then its lift
    sync_none(
        &mut c,
        8,
        json!([{"at": "8", "venues": {"id": "dex.intear.near", "programs_removed": progs}}]),
    );
    assert!(!has(&c, "Plach overflow", "plx.near") && has(&c, "Plach overflow", "far.near"));
    assert_eq!(index_bytes(), idx, "a program removal writes no index");
    sync_none(&mut c, 9, json!([]));
    assert!(has(&c, "Plach lift", "plx.near"));
    assert_eq!(index_bytes(), idx, "its lift writes no index");
}

/// CTO ruling 24 Nov 19:00Z (W2b point 1): an event never calls a venue off while its row keeps it on. far.near (index
/// 232 = 32 + 200, overlay page 7) is restricted, the owner allows it against that restriction (an allow-override
/// bound to seq 2: its gate 2), and a `pages: []` sync lifts the restriction, which clears the bound override: the gate
/// goes 2 -> 1 (the row's own flag decides) while the row's `enabled` stays on and page 7 stays unread. The event names
/// index 232 with its new gate 1 and never as switched off. Red before: `venues_off_idx` listed `232:enabled+...`.
#[test]
fn wp5b_an_override_cleared_over_a_row_kept_on_is_never_named_off() {
    let mut c = new_account();
    allocated();
    let d = sync_all(&mut c, 1, json!({"venues": [rhea_entry("far.near", 200)]}), json!([]), 0);
    assert!(listed(&d, "applied", "venues:far.near"), "{d}");
    sync_none(&mut c, 2, json!([{"at": "2", "venues": {"id": "far.near", "enabled": false}}]));
    assert!(!effective(&c, "far.near").unwrap().enabled, "restricted");
    sync_ctx(T0 + 3);
    c.venue_override(a("far.near"), crate::platform::controls::OverrideState::Enabled, Some(U64(2)));
    assert!(effective(&c, "far.near").unwrap().enabled, "the owner's allow");
    platform::reads_take();
    let d = sync_none(&mut c, 4, json!([]));
    let read = platform::reads_take();
    assert!(effective(&c, "far.near").unwrap().enabled, "the row keeps it on");
    let strs = |k: &str| -> Vec<String> {
        d[k].as_array().map_or(vec![], |a| a.iter().filter_map(|e| e.as_str().map(String::from)).collect())
    };
    let named_off = strs("venues_off_idx").iter().any(|e| e.starts_with("232:"))
        || strs("venues_gate_idx").iter().any(|e| e.starts_with("232:") && e.contains("=0"));
    assert!(!named_off, "a venue its row keeps on named off: {d}");
    assert!(!went_off(&d, "far.near"), "{d}");
    assert!(listed(&d, "venues_gate_idx", "232:enabled=1+orderable=1+chain_leg=1+relayer=1"), "{d}");
    assert!(
        !read.iter().any(|k| *k == rkey(Rk::Row("far.near")) || *k == rkey(Rk::Index(7, 0))),
        "page 7 read: {read:?}"
    );
}

// ======================= W2c: the generation bump at O(page) (CTO rulings 24 Nov 20:27Z, 21:14Z) =======================

/// The factory as W2c's tests read it: each venue generation's sections, kept once the next starts (the factory's
/// frozen pages, `get_platform_pages_gen`), and the current one.
struct Fac {
    gens: Vec<Value>,
}

impl Fac {
    /// What `start_sync` asks and the factory serves: the overlay pages at the account's generation in flight (its
    /// `Rk::Vt` target) when it has one, else the current generation.
    fn read(&self, seq: u64, pages: &[u8], restrict: Value) -> (Vec<u8>, u32, Option<u32>) {
        let vt: Option<Vt> = platform::read(K_VT).unwrap();
        let cur = self.gens.len() as u32 - 1;
        let at = vt.map(|_| platform::try_load_light().unwrap().pc.map_or(0, |p| p.venue_gen));
        let g = at.unwrap_or(cur);
        let asked = pages.iter().fold(0, |m, p| m | overlay_page_mask(*p));
        let mut v: Value =
            near_sdk::serde_json::from_slice(&cfg_read(seq, &self.gens[g as usize], restrict, g, asked))
                .unwrap();
        v["venue_gen"] = json!(cur);
        (v.to_string().into_bytes(), asked, at)
    }

    fn sync(&self, c: &mut TradingAccount, seq: u64, pages: &[u8], restrict: Value) -> Value {
        let (raw, asked, at) = self.read(seq, pages, restrict);
        sync_ctx(T0 + seq);
        c.apply_platform_pages_at(&raw, asked, at, NEAR);
        synced()
    }
}

fn in_flight() -> Option<Vt> {
    platform::read(K_VT).unwrap()
}

fn live(c: &TradingAccount, id: &str) -> Option<crate::platform::EffectiveVenueView> {
    effective(c, id).filter(|v| !v.removed)
}

/// A Rhea classic entry that takes no new orders (`orderable: false`: a narrowing patch, applied at once).
fn rhea_unorderable(id: &str, idx: usize) -> Value {
    json!({"id": id, "idx": idx, "family": "RheaClassic", "orderable": false})
}

/// CTO ruling 24 Nov 21:14Z point 7, the exact sequence: set b, land `venues:0`, set c, then list, delist and patch on
/// that account until it completes b and then c. Generation a (0) lists a0 (page 0), a1 (page 1), ar (page 2) and kp
/// (page 7). b (1) moves kp to page 0 and lists nb there (b only), relists a1 on page 1 not orderable (a patch),
/// moves ar within page 2, lists b7 on page 7 and drops a0. c (2) keeps kp and a1 at new indices, lists c5, and drops
/// nb, ar and b7. The account lands b's page 0 (the transition starts), the factory sets c, and the account, asking its
/// pages at b (`get_platform_pages_gen`), lands b's other pages one sync each (with an owner switch-off on ar while it
/// is still an entry of a: it moves with it) until b completes (a0 becomes a recovery row); then it lands c a page a
/// sync. No window: every row listed in both a and b stays live throughout. Red at 8e2c2145a: a page of a new
/// generation read alone is `gen_partial` and nothing moves, and once c is set no read of b is ever served (rule 5).
#[test]
fn w2c_set_b_land_one_page_set_c_then_list_delist_patch_until_b_then_c_complete() {
    let mut c = new_account();
    allocated();
    let sa = json!({"venues": [rhea_entry("a0.near", 0), rhea_entry("a1.near", 30), rhea_entry("ar.near", 60),
        rhea_entry("kp.near", 200)]});
    let sb = json!({"venues": [rhea_entry("kp.near", 5), rhea_entry("nb.near", 6), rhea_unorderable("a1.near", 31),
        rhea_entry("ar.near", 70), rhea_entry("b7.near", 201)]});
    let cc =
        json!({"venues": [rhea_entry("kp.near", 3), rhea_entry("a1.near", 40), rhea_entry("c5.near", 150)]});
    let d = sync_all(&mut c, 1, sa.clone(), json!([]), 0);
    for id in ["a0", "a1", "ar", "kp"] {
        assert!(listed(&d, "applied", &format!("venues:{id}.near")), "{d}");
    }
    // set b; the account lands its page 0 alone
    let mut fac = Fac { gens: vec![sa, sb] };
    let d = fac.sync(&mut c, 2, &[0], json!([]));
    assert_eq!(refused(&d, "venues:0"), None, "a page of b lands alone: {d}");
    assert_eq!(c.get_platform_state().venue_gen, 1);
    let t = in_flight().expect("the transition from a is in flight");
    assert_eq!((t.from, t.landed), (0, 1));
    assert_eq!(live(&c, "kp.near").map(|v| v.index), Some(37), "kp moved to b's index 5");
    assert_eq!(live(&c, "nb.near").map(|v| v.index), Some(38), "nb listed at b's index 6");
    for id in ["a0.near", "a1.near", "ar.near"] {
        assert!(
            live(&c, id).is_some_and(|v| v.enabled),
            "{id}: an entry of a stays live until its b page lands"
        );
    }
    // set c; the account still asks b's pages (frozen at the factory) until b completes
    fac.gens.push(cc);
    sync_ctx(T0 + 3);
    c.venue_override(a("ar.near"), crate::platform::controls::OverrideState::Disabled, None);
    assert!(!live(&c, "ar.near").unwrap().enabled, "the owner's switch-off on an entry of a");
    let d = fac.sync(&mut c, 4, &[1], json!([]));
    assert!(listed(&d, "applied", "venues:a1.near"), "a1 moved with its patch: {d}");
    assert_eq!(
        live(&c, "a1.near").map(|v| (v.index, v.orderable)),
        Some((63, false)),
        "patched at b's index 31"
    );
    // §12.1 5b: a page read frozen (b's, the factory at c) is not stamped: it still lags c's text
    let read_of = |c: &TradingAccount, name: &str| {
        c.get_platform_state().pages.iter().find(|p| p.name == name).map(|p| p.read.0)
    };
    assert_eq!(read_of(&c, "venues:1"), Some(1), "venues:1 read frozen at seq 4 keeps seq 1's stamp");
    let d = fac.sync(&mut c, 5, &[2], json!([]));
    assert!(listed(&d, "applied", "venues:ar.near"), "{d}");
    let ar = live(&c, "ar.near").unwrap();
    assert_eq!(ar.index, 102, "ar at b's index 70");
    assert!(!ar.enabled, "the owner's switch-off moved with ar");
    for (seq, p) in [(6, 3), (7, 4), (8, 5), (9, 6)] {
        let d = fac.sync(&mut c, seq, &[p], json!([]));
        assert!(d["refused"].as_array().unwrap().is_empty(), "venues:{p}: {d}");
        assert!(in_flight().is_some() && live(&c, "a0.near").is_some(), "a0 live until b completes");
    }
    let d = fac.sync(&mut c, 10, &[7], json!([]));
    assert!(listed(&d, "applied", "venues:b7.near") && listed(&d, "applied", "venues:a0.near"), "{d}");
    assert!(in_flight().is_none(), "b complete");
    assert!(live(&c, "a0.near").is_none(), "a0 (dropped by b) is a recovery row");
    assert!(matches!(platform::read_row("a0.near").unwrap(), Some(Val::Gone(g)) if g.gen == 0 && g.idx == 0));
    assert_eq!(live(&c, "b7.near").map(|v| v.index), Some(233));
    // the next sync asks the current generation, c, and lands it a page a sync
    let d = fac.sync(&mut c, 11, &[0], json!([]));
    assert_eq!(c.get_platform_state().venue_gen, 2);
    assert_eq!(in_flight().map(|t| t.from), Some(1), "c's transition, from b");
    assert!(listed(&d, "applied", "venues:kp.near"), "{d}");
    assert_eq!(live(&c, "kp.near").map(|v| v.index), Some(35));
    assert!(live(&c, "nb.near").is_some(), "nb (b only) stays live until c completes (point 4)");
    // an entry of b in flight sits at its table index there (256 + 1 x 224 + idx), its slot OLD_SLOT0 + idx: an
    // owner's switch-off names the table index and reaches the row
    assert_eq!(live(&c, "nb.near").map(|v| v.index), Some(486));
    sync_ctx(T0 + 11);
    c.venue_override(a("nb.near"), crate::platform::controls::OverrideState::Disabled, None);
    let e = super::v170_config::events("config_override_set");
    assert_eq!(e.last().map(|e| e["index"].clone()), Some(json!(486)), "{e:?}");
    assert!(!live(&c, "nb.near").unwrap().enabled, "the switch-off reaches the entry in flight");
    for (seq, p) in (12..).zip(1..8u8) {
        fac.sync(&mut c, seq, &[p], json!([]));
    }
    assert!(in_flight().is_none(), "c complete");
    assert_eq!(read_of(&c, "venues:1"), Some(12), "c's venues:1, current, is stamped");
    for id in ["nb.near", "ar.near", "b7.near"] {
        assert!(live(&c, id).is_none(), "{id}: dropped by c, a recovery row of b");
        assert!(matches!(platform::read_row(id).unwrap(), Some(Val::Gone(g)) if g.gen == 1), "{id}");
    }
    assert_eq!(live(&c, "a1.near").map(|v| v.index), Some(72), "relisted at c's 40");
    assert_eq!(live(&c, "c5.near").map(|v| v.index), Some(182));
    assert_eq!(live(&c, "kp.near").map(|v| v.index), Some(35));
}

/// CTO ruling 24 Nov 21:14Z point 4, the accepted consequence's test: set b, land `venues:0`, set c, restrict a b-only
/// venue; the account's next sync (`pages: []`) turns that venue off while the account is still mid-b. Red at
/// 8e2c2145a: `venues:0` of b read alone was `gen_partial`, so nb never went live there.
#[test]
fn w2c_restrict_a_b_only_venue_while_mid_b() {
    let mut c = new_account();
    allocated();
    let sa = json!({"venues": [rhea_entry("a0.near", 0), rhea_entry("kp.near", 200)]});
    let sb = json!({"venues": [rhea_entry("kp.near", 5), rhea_entry("nb.near", 6)]});
    sync_all(&mut c, 1, sa.clone(), json!([]), 0);
    let mut fac = Fac { gens: vec![sa, sb] };
    fac.sync(&mut c, 2, &[0], json!([]));
    assert!(live(&c, "nb.near").is_some_and(|v| v.enabled), "nb live mid-b");
    fac.gens.push(json!({"venues": [rhea_entry("kp.near", 3)]}));
    let d = sync_none(&mut c, 3, json!([{"at": "3", "venues": {"id": "nb.near", "enabled": false}}]));
    assert!(went_off(&d, "nb.near"), "{d}");
    assert!(!live(&c, "nb.near").unwrap().enabled, "the restriction reaches it");
    assert_eq!(in_flight().map(|t| (t.from, t.landed)), Some((0, 1)), "still mid-b");
    assert_eq!(c.get_platform_state().venue_gen, 1);
}

/// W2c: a restriction reaches an entry still in flight (its switch-off is `Vt::off` at its slot there, read at its table
/// index 256 + from x 224 + idx), and moves with it when its page lands. a lists a0 (page 0) and ar (page 2); b moves
/// both; the account lands b's page 0, the platform restricts ar, then the account lands page 2.
#[test]
fn w2c_a_restriction_reaches_an_entry_in_flight_and_moves_with_it() {
    let mut c = new_account();
    allocated();
    let sa = json!({"venues": [rhea_entry("a0.near", 0), rhea_entry("ar.near", 60)]});
    let sb = json!({"venues": [rhea_entry("a0.near", 1), rhea_entry("ar.near", 70)]});
    sync_all(&mut c, 1, sa.clone(), json!([]), 0);
    let fac = Fac { gens: vec![sa, sb] };
    fac.sync(&mut c, 2, &[0], json!([]));
    assert_eq!(
        live(&c, "ar.near").map(|v| (v.index, v.enabled)),
        Some((316, true)),
        "ar in flight at a's 60"
    );
    let r = json!([{"at": "3", "venues": {"id": "ar.near", "enabled": false}}]);
    let d = sync_none(&mut c, 3, r.clone());
    assert!(went_off(&d, "ar.near"), "{d}");
    assert_eq!(live(&c, "ar.near").map(|v| (v.index, v.enabled)), Some((316, false)), "off in flight");
    let d = fac.sync(&mut c, 4, &[2], r);
    assert!(listed(&d, "applied", "venues:ar.near"), "{d}");
    assert_eq!(
        live(&c, "ar.near").map(|v| (v.index, v.enabled)),
        Some((102, false)),
        "moved to b's 70, still off"
    );
    assert!(
        !went_off(&d, "ar.near") && !d["venues_on"].to_string().contains("ar.near"),
        "no switch at the move: {d}"
    );
}

/// Rule 5 as ruled (24 Nov 21:14Z): mid-transition, a read of any generation but the one in flight leaves the overlay
/// pages unread (`gen_stale`): the old factory view's current text (c) is never landed over b's.
#[test]
fn w2c_a_read_of_another_generation_mid_transition_is_gen_stale() {
    let mut c = new_account();
    allocated();
    let sa = json!({"venues": [rhea_entry("a0.near", 0), rhea_entry("kp.near", 200)]});
    sync_all(&mut c, 1, sa.clone(), json!([]), 0);
    let fac = Fac { gens: vec![sa, json!({"venues": [rhea_entry("kp.near", 5)]})] };
    fac.sync(&mut c, 2, &[0], json!([]));
    let raw =
        cfg_read(3, &json!({"venues": [rhea_entry("c1.near", 30)]}), json!([]), 2, overlay_page_mask(1));
    sync_ctx(T0 + 3);
    c.apply_platform_pages(&raw, overlay_page_mask(1), NEAR);
    let d = synced();
    assert_eq!(refused(&d, "venues:1").as_deref(), Some("gen_stale"), "{d}");
    assert!(live(&c, "c1.near").is_none());
    assert_eq!(in_flight().map(|t| t.landed), Some(1));
}

/// W2c (independent of the transition code): over the sync oracle's reachable configs (overlay entries across pages,
/// removals, recovery rows, label families, Plach rows, restrictions on unread pages, owner overrides), a bump landed
/// a page a sync (8 syncs, the first starts the transition and the 8th completes it) ends exactly where 8e2c2145a's
/// atomic rule (`rebase_venues` on one whole read, forced by `ATOMIC_BUMP`, every row loaded by `load_all`, so each
/// entry it drops is named as 8e2c2145a named it) does: the same table (every row's id, index, flags, caps, removal),
/// the same rows by id as the account reads them, the same platform state.
#[test]
fn w2c_page_by_page_bump_ends_where_the_atomic_rebase_does() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let rows_of = |s: &Storage| -> BTreeMap<Vec<u8>, Val> {
        let gen = s.get(K_PC).map_or(0, |b| near_sdk::borsh::from_slice::<Pc>(b).unwrap().venue_gen);
        let vt = stored_vt(s);
        s.iter()
            .filter(|(k, _)| k.starts_with(K_VROW))
            .map(|(k, v)| (k.clone(), live_val(near_sdk::borsh::from_slice(v).unwrap(), gen, || vt.clone())))
            .collect()
    };
    let (mut compared, mut moved_ids, mut overridden) = (0, 0, 0);
    for case in 0..40 {
        let mut c = new_account();
        allocated();
        let mut w = World {
            gen: 0,
            seq: 0,
            entries: BTreeMap::new(),
            next_idx: rnd(30),
            keys: BTreeMap::new(),
            next_slot: COMPILED_KEY_SLOTS,
            restrict: vec![],
            base_off: false,
            fee: 100,
            moved: 0,
            frozen: BTreeMap::new(),
            plan: vec![],
        };
        let mut now = T0;
        for _ in 0..4 {
            w.step(&mut rnd);
            now += 3_600 * 1_000_000_000;
            let (raw, _, _) = w.read(ALL_PAGES);
            sync_ctx(now);
            c.apply_config(&raw, Some(ALL_PAGES), NEAR, false);
        }
        if rnd(2) == 0 {
            sync_ctx(now);
            let rows = c.get_effective_venues();
            if let Some(r) = rows.iter().find(|r| r.index >= BASE_SLOTS as u16 && !r.removed) {
                c.venue_override(r.id.clone(), crate::platform::controls::OverrideState::Disabled, None);
                overridden += 1;
            }
        }
        let before: BTreeSet<String> =
            w.entries.values().map(|e| e["id"].as_str().unwrap().to_string()).collect();
        // the bump: a subset kept at new indices (the world's own rule), the restrictions kept
        let restrict = w.restrict.clone();
        w.plan = vec![b'b'];
        w.step(&mut rnd);
        w.restrict = restrict;
        moved_ids += w.entries.values().filter(|e| before.contains(e["id"].as_str().unwrap())).count();
        now += 3_600 * 1_000_000_000;
        let s0 = snapshot();
        for k in 0..N_OVERLAY_PAGES as u8 {
            let (raw, at, _) = w.read(overlay_page_mask(k));
            sync_ctx(now);
            c.apply_config_with(
                &raw,
                Some(overlay_page_mask(k)),
                at,
                NEAR,
                false,
                crate::platform::load_for_sync,
            );
        }
        assert!(in_flight().is_none(), "case {case}: the 8th landing completes");
        // the state once the next sync (the same read, whole) has run on top: a restriction resolved in the sync that
        // refuses its venue's entry (an `overlap`) leaves a switch-off at that entry's index until the next sync drops
        // it as `unknown_venue`, on either path; page by page, the landings after it already did
        let settle = |c: &mut TradingAccount| {
            let (raw, _, _) = w.read(ALL_PAGES);
            sync_ctx(now + 1);
            c.apply_config(&raw, Some(ALL_PAGES), NEAR, false);
            near_sdk::serde_json::to_value(c.get_platform_state()).unwrap()
        };
        let (va, ra) =
            (near_sdk::serde_json::to_value(c.get_effective_venues()).unwrap(), rows_of(&snapshot()));
        let sa = settle(&mut c);
        restore(&s0);
        crate::platform::machine::ATOMIC_BUMP.with(|x| x.set(true));
        let (raw, _, _) = w.read(OVERLAY_PAGES);
        sync_ctx(now);
        c.apply_config_with(&raw, Some(OVERLAY_PAGES), None, NEAR, false, load_all);
        crate::platform::machine::ATOMIC_BUMP.with(|x| x.set(false));
        let (vb, rb) =
            (near_sdk::serde_json::to_value(c.get_effective_venues()).unwrap(), rows_of(&snapshot()));
        let sb = settle(&mut c);
        assert_eq!(va, vb, "case {case}: the table, page by page vs atomic");
        assert_eq!(ra, rb, "case {case}: the rows by id");
        assert_eq!(sa, sb, "case {case}: the platform state");
        compared += 1;
    }
    println!("W2c differential: {compared} bumps compared ({moved_ids} ids moved, {overridden} with an owner override)");
    assert!(compared == 40 && moved_ids > 20 && overridden > 5, "the draws reach the cases");
}
