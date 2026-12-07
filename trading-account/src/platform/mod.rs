//! v1.7 platform config in the TA (docs/contracts/ta-final-plan.md §3.3-§3.8, WP5; binding checklist
//! docs/money-flows/config-sync-restrictions.md).
//!
//! - `model`: sections, the 13 limits, features, `VenueSpec v1`, the fixed `oneclick` / `home`
//!   slots, fee records (5a).
//! - `records`: the raw-key records `pc pq pv px po oa ps` (5a).
//! - `effective`: `pc` + the overlay `px` + the overrides `po` (5a).
//! - `parse` + `machine`: the factory read and the sync's state machine (5b).
//! - `controls`: the owner and device controls on both owner doors and the device's execute (5c).
//!
//! `STATE` is unchanged; every record is absent until something writes it, and absent = the
//! compiled defaults, so `migrate` writes nothing new (U4). Nothing here is wired into placement,
//! fires or callbacks yet (5d/5e).
pub mod controls;
pub mod created;
pub mod dispatch;
pub mod effective;
pub mod machine;
pub mod model;
pub mod parse;
pub mod records;
pub mod roles;

use crate::*;
use effective::Effective;
use machine::{Ctx, Mode, Report};
use model::*;
use records::*;

/// Plan §5.6 / checklist rule 1: the caller attaches 150 TGas; the read is a view of VIEW_GAS_BASE plus VIEW_GAS_PAGE
/// per page asked; the callback gets static gas plus all leftover gas.
/// Doc §A.2 c (CTO ruling 18 Nov 09:28Z): 2x the measured need, the result's data receipt included (the sandbox's
/// fee lines are mainnet's: 64,895,726 gas a byte). VIEW_GAS_PAGE: a page at P costs the view 1.096 TGas of wasm
/// (the lead's rows, 2 pages 10.900 -> 9 pages 17.476 TGas) + 12.2 KB x 64,895,726 = 0.80 TGas, 1.90, x 2 = 3.8 -> 4.
/// VIEW_GAS_BASE: ceil(2 x the worse in-sync view at 0 pages with R full, on the factory that returns the restrictions'
/// stored text): the most items (`g5_view_max_item_count`, 358 restrictions, 16,344 B) burnt 4.740 TGas, the mixed set
/// (`g5_restrict_only_at_r_real_factory`, 146 restrictions, 16,330 B) 3.813; 2 x 4.740 = 9.48 -> 10. (The 1.4.0 view
/// re-parsing each body burnt 9.75 TGas as a call at 0 pages, 7.80 of it wasm.)
pub const MIN_SYNC_GAS: u64 = 150;
const VIEW_GAS_BASE: u64 = 10;
const VIEW_GAS_PAGE: u64 = 4;
const GAS_SYNC_CB: u64 = 30;
/// Plan §5.9: past this the event's lists become counts plus `truncated: true`.
pub const MAX_EVENT_LIST_BYTES: usize = 8 * 1_024;
/// `config_fields_ignored`'s list bound (then a count plus `truncated: true`), so a sync's logs stay
/// under NEAR's 16 KiB per receipt next to `config_synced`.
pub const MAX_IGNORED_BYTES: usize = 2 * 1_024;

/// Dispatch on a record's version byte (review m6): v1 is the only layout this code knows. Any
/// other version (a newer layout read after a downgrade), or bytes that don't decode, is None:
/// never misread as v1.
fn decode<T: near_sdk::borsh::BorshDeserialize>(b: &[u8]) -> Option<T> {
    match b.first() {
        Some(&RECORD_V1) => near_sdk::borsh::from_slice(b).ok(),
        _ => None,
    }
}

pub(crate) fn read<T: near_sdk::borsh::BorshDeserialize>(k: &[u8]) -> Result<Option<T>, &'static str> {
    match env::storage_read(k) {
        None => Ok(None),
        Some(b) => decode(&b).map(Some).ok_or("state"),
    }
}

/// `oa`, read tolerantly: a consent is droppable (the app re-prompts on `config_consent_dropped`),
/// so an `oa` this code can't decode reads as empty and the next stored consent replaces it.
fn read_oa() -> Oa {
    env::storage_read(K_OA).and_then(|b| decode(&b)).unwrap_or_default()
}

/// `pc` as stored (`Pc::fixed`: the fixed part, the limit and feature atoms): one bounded read (WP5b).
pub(crate) fn read_pc() -> Result<Option<Pc>, &'static str> {
    read::<Pc>(K_PC)
}

/// A page of atoms (a section's or a relayer page's), absent = none.
fn read_atoms(k: &[u8]) -> Result<Vec<(ItemKey, Val)>, &'static str> {
    Ok(read::<Atoms>(k)?.map(|a| a.atoms).unwrap_or_default())
}

/// The relayer section's applied atoms (the 4 relayer page records).
pub(crate) fn read_relayer() -> Result<Vec<(ItemKey, Val)>, &'static str> {
    let mut out = vec![];
    for p in 0..N_RELAYER_PAGES as u8 {
        out.extend(read_atoms(&rkey(Rk::Relayer(p)))?);
    }
    Ok(out)
}

/// One section's applied atoms (`PAGED_SECTIONS`), or the relayer section's.
pub(crate) fn read_section(s: u8) -> Result<Vec<(ItemKey, Val)>, &'static str> {
    if s == S_RELAYER {
        read_relayer()
    } else {
        read_atoms(&rkey(Rk::Section(s)))
    }
}

#[cfg(test)]
thread_local! {
    /// WP5b W2 tests: every venue row and page index key read, in order (`reads_take`).
    static READS: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(vec![]) };
    /// W2b tests: the platform saves so far (`save`), for the stale-memo tripwire (`Dispatch::fresh`).
    static SAVES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The platform saves so far (tests).
#[cfg(test)]
pub(crate) fn saves() -> u64 {
    SAVES.with(|s| s.get())
}

/// The venue row and page index keys read since the last call (tests).
#[cfg(test)]
pub(crate) fn reads_take() -> Vec<Vec<u8>> {
    READS.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

/// A venue's row as stored, absent = none (WP5b: the one read a call naming a venue makes per id).
pub(crate) fn read_vrow(id: &str) -> Result<Option<VRow>, &'static str> {
    #[cfg(test)]
    READS.with(|r| r.borrow_mut().push(rkey(Rk::Row(id))));
    read::<VRow>(&rkey(Rk::Row(id)))
}

/// A venue's row as this account holds it now (`live_val`: the stored generation and transition read for it).
pub(crate) fn read_row(id: &str) -> Result<Option<Val>, &'static str> {
    let Some(r) = read_vrow(id)? else { return Ok(None) };
    let gen = read_pc()?.map_or(0, |p| p.venue_gen);
    let vt = read::<Vt>(K_VT)?;
    Ok(Some(live_val(r, gen, || vt)))
}

/// The ids a page index lists in generation `gen`.
pub(crate) fn read_index(i: u8, gen: u32) -> Result<Vec<String>, &'static str> {
    Ok(read_index_rows(i, gen)?.into_iter().map(|(id, _)| id).collect())
}

/// `read_index` with each id's row as the index carries it (`Snap`; WP5b W2b).
pub(crate) fn read_index_rows(i: u8, gen: u32) -> Result<Vec<(String, Snap)>, &'static str> {
    #[cfg(test)]
    READS.with(|r| r.borrow_mut().push(rkey(Rk::Index(i, gen))));
    Ok(read::<PIdx>(&rkey(Rk::Index(i, gen)))?
        .filter(|x| i == BASE_IDX || x.gen == gen)
        .map(|x| x.rows)
        .unwrap_or_default())
}

/// W2c: the generation in flight's page indices (`t.from`'s), each id with its row as the index carries it, the
/// entries a landed page moved left out: the rows still live in that space (and its recovery rows).
pub(crate) fn read_old_lists(t: &Vt) -> Result<Vec<(String, Snap)>, &'static str> {
    Ok(read_old_pages(t)?.0)
}

/// The generation in flight's lists (`read_old_lists`) and its 8 page indices as stored (`Records::old_idx`).
type OldPages = (Vec<(String, Snap)>, RawRecords);

/// `read_old_lists` with the 8 page indices' keys and bytes as stored, read once.
fn read_old_pages(t: &Vt) -> Result<OldPages, &'static str> {
    let (mut out, mut raw) = (vec![], vec![]);
    for i in 0..N_OVERLAY_PAGES as u8 {
        let k = rkey(Rk::Index(i, t.from));
        #[cfg(test)]
        READS.with(|r| r.borrow_mut().push(k.clone()));
        let b = env::storage_read(&k);
        let rows = match &b {
            None => vec![],
            Some(b) => {
                Some(decode::<PIdx>(b).ok_or("state")?).filter(|x| x.gen == t.from).map_or(vec![], |x| x.rows)
            }
        };
        for (id, s) in rows {
            let moved = matches!(s, Snap::Venue { idx: Some(x), .. } if t.moved(x));
            if !moved {
                out.push((id, s));
            }
        }
        raw.push((k, b));
    }
    Ok((out, raw))
}

/// Every platform record as stored (absent = default) except the venue rows: `pc` (fixed), its section and relayer
/// pages, `pq pv px po oa ps` and `1c`. Err("state") if a record has a version this code doesn't know or doesn't
/// decode (a sync then refuses with an event; nothing is written). `oa` and the owner's `1c` are read tolerantly:
/// `1c` is not a platform record (no version byte), and one this code can't decode (a v1.4.0 layout, RA5-2) is left
/// as it is. WP5b: what a control that names no venue reads; its `save` writes no venue row.
pub fn try_load_light() -> Result<Records, &'static str> {
    let raw_1c = env::storage_read(crate::intents::K_ONECLICK);
    let own_1c: Option<crate::intents::OneClickConfig> =
        raw_1c.as_ref().and_then(|b| near_sdk::borsh::from_slice(b).ok());
    let own_1c_unreadable = if own_1c.is_none() { raw_1c } else { None };
    let ps = match env::storage_read(K_PS) {
        None => None,
        Some(b) => Some(u64::from_le_bytes(b.try_into().map_err(|_| "state")?)),
    };
    let pc = match read_pc()? {
        Some(mut pc) => {
            for s in PAGED_SECTIONS.into_iter().chain([S_RELAYER]) {
                pc.atoms.extend(read_section(s)?);
            }
            pc.atoms.sort_by(|x, y| x.0.cmp(&y.0));
            Some(pc)
        }
        None => None,
    };
    Ok(Records {
        idx_gen: None,
        pc,
        pq: read(K_PQ)?.unwrap_or_default(),
        pv: read(K_PV)?.unwrap_or_default(),
        px: read(K_PX)?,
        po: read(K_PO)?,
        oa: read_oa(),
        ps,
        own_1c,
        own_1c_unreadable,
        venues_read: None,
        idx_read: 0,
        idx_live: None,
        plach: [0; OVERLAY_BITS_BYTES],
        flags: Default::default(),
        vt: read(K_VT)?,
        old_lists: None,
        old_idx: vec![],
        vt_done: None,
    })
}

/// `Rk::Plach` as stored (absent = no live Plach overlay row).
fn read_plach() -> Result<[u8; OVERLAY_BITS_BYTES], &'static str> {
    Ok(read::<PlachBits>(&rkey(Rk::Plach))?.map_or([0; OVERLAY_BITS_BYTES], |b| b.bits))
}

/// Adds the rows of `ids` (absent ones too) to `r`'s loaded set, each as the account holds it now (`live_val`).
fn load_rows(r: &mut Records, ids: std::collections::BTreeSet<String>) -> Result<(), &'static str> {
    let gen = r.pc.as_ref().map_or(0, |p| p.venue_gen);
    let mut venues = vec![];
    for id in ids.iter() {
        if let Some(row) = read_vrow(id)? {
            venues.push((ItemKey::new(S_VENUES, 0, id), live_val(row, gen, || r.vt.clone())));
        }
    }
    if !venues.is_empty() {
        let pc = r.pc.get_or_insert_with(|| Pc::compiled(0));
        pc.atoms.extend(venues);
        pc.atoms.sort_by(|x, y| x.0.cmp(&y.0));
    }
    r.venues_read.get_or_insert_with(Default::default).extend(ids);
    Ok(())
}

/// WP5b W2 (docs/contracts/ta-170-wp5b-layout.md §4): what a sync of the read `p` loads, and nothing that grows with
/// the table. The base index (at most 32 base patches) and the indices of the overlay pages the read applies, each
/// with every row it lists; the rows of every venue id the read names (published atoms, `skip`, the restrictions'
/// venues), of every id pending in `pq`, and of each published exact entry's one-label parent (the overlap check);
/// the parent flag of each published label entry; `Rk::Plach`; and, when the read carries a new venue generation,
/// which overlay indices list a row (`venue_state`). An older generation's recovery row is read only by its id.
/// `pv`'s ids are not read: a veto is checked by identity, never against a row.
pub(crate) fn load_for_sync(p: &parse::Published, f: &Facts) -> Result<Records, &'static str> {
    let mut r = try_load_light()?;
    let gen = r.pc.as_ref().map_or(0, |p| p.venue_gen);
    let mut ids: std::collections::BTreeSet<String> = read_index(BASE_IDX, gen)?.into_iter().collect();
    r.idx_read = 1 << BASE_IDX;
    // W2c: the read's overlay pages are of generation `at` (`machine::pages_gen`): their page indices there are the
    // ones this sync rewrites. A read at a new generation also reads which of the current one's indices list a row
    // (`venue_state`); a transition in flight never moves its own target.
    // Pages the sync leaves unread (`gen_stale`, `gen_unknown`: machine step 0) load no index: another generation's
    // index is no index of the one this sync writes.
    let read_pages = ((p.read & OVERLAY_PAGES) >> PG_OVERLAY) as u8;
    let at = machine::pages_gen(p).unwrap_or(gen);
    let applies = match &r.vt {
        Some(_) => machine::pages_gen(p) == Some(gen),
        None => at >= gen,
    };
    let mut live = 0u8;
    for i in (0..N_OVERLAY_PAGES as u8).filter(|i| applies && read_pages & (1 << i) != 0) {
        let listed = read_index(i, at)?;
        ids.extend(listed);
        r.idx_read |= 1 << i;
    }
    if applies {
        r.idx_gen = Some(at);
    }
    if at > gen && r.vt.is_none() {
        for i in 0..N_OVERLAY_PAGES as u8 {
            live |= ((!read_index(i, gen)?.is_empty()) as u8) << i;
        }
        r.idx_live = Some(live);
    }
    // the sync that lands the last page of a transition (one in flight, or one this read starts and lands whole) names
    // the rows that turn into recovery rows: the finished generation's page indices, its moved entries left out
    let from = match &r.vt {
        Some(t) => Some(t.clone()),
        None if at > gen => Some(Vt {
            v: RECORD_V1,
            from: gen,
            landed: 0,
            moved: [0; OVERLAY_BITS_BYTES],
            off: [0; OVERLAY_SLOTS / 2],
            plach: [0; OVERLAY_BITS_BYTES],
        }),
        None => None,
    };
    if let Some(t) = from.filter(|t| t.landed | read_pages == u8::MAX) {
        (r.old_lists, r.old_idx) = read_old_pages(&t).map(|(l, raw)| (Some(l), raw))?;
    }
    collect_venue_ids_and_flags(p, f, &mut r, &mut ids, true);
    r.plach = read_plach()?;
    load_rows(&mut r, ids)?;
    Ok(r)
}

fn collect_venue_ids_and_flags(
    p: &parse::Published,
    f: &Facts,
    r: &mut Records,
    ids: &mut std::collections::BTreeSet<String>,
    check_flags: bool,
) {
    let venue = |k: &&ItemKey| k.section == S_VENUES;
    let named = p.atoms.keys().chain(p.skip.iter()).chain(r.pq.items.iter().map(|e| &e.key)).filter(venue);
    let mut named: std::collections::BTreeSet<String> = named.map(|k| k.key.clone()).collect();
    named.extend(p.restrict.iter().filter_map(|x| match &x.item {
        parse::RItem::Venue { id, .. } => Some(id.clone()),
        _ => None,
    }));
    for (k, v) in p.atoms.iter().filter(|(k, _)| k.section == S_VENUES && f.base_index(&k.key).is_none()) {
        let Val::Venue(Some(s)) = v else { continue };
        if dispatch::label_family(s.family) {
            let set = check_flags && env::storage_has_key(&rkey(Rk::Flag(&k.key)));
            r.flags.insert(k.key.clone(), set);
        } else if let Some(parent) = dispatch::label_parent(&k.key) {
            named.insert(parent.to_string());
        }
    }
    // a base id's row is in the base index, loaded above
    ids.extend(named.into_iter().filter(|id| f.base_index(id).is_none()));
}

/// Fast initial load for `TradingAccount::init`: only `po` (if `follow: false`), `px`, `pc`, and `ps`
/// exist; no sections, indices, or venue rows exist yet, while keeping WP5b's loaded-set tripwires accurate.
pub(crate) fn load_for_init(p: &parse::Published, f: &Facts) -> Result<Records, &'static str> {
    let mut r = Records {
        idx_gen: None,
        pc: read_pc()?,
        pq: Default::default(),
        pv: Default::default(),
        px: read(K_PX)?,
        po: read(K_PO)?,
        oa: Default::default(),
        ps: Some(0),
        own_1c: None,
        own_1c_unreadable: None,
        venues_read: None,
        idx_read: (1 << BASE_IDX) | u16::from(((p.read & OVERLAY_PAGES) >> PG_OVERLAY) as u8),
        idx_live: None,
        plach: [0; OVERLAY_BITS_BYTES],
        flags: Default::default(),
        vt: None,
        old_lists: None,
        old_idx: vec![],
        vt_done: None,
    };
    let at = machine::pages_gen(p).unwrap_or(0);
    r.idx_gen = Some(at);
    if at > 0 {
        r.idx_live = Some(0);
    }
    let mut ids = std::collections::BTreeSet::new();
    collect_venue_ids_and_flags(p, f, &mut r, &mut ids, false);
    r.venues_read = Some(ids);
    Ok(r)
}

/// `try_load_light` with the venue rows of the table this account enumerates: the base patches and the current
/// generation's overlay rows (the 9 page indices), and the rows of `extra` ids and their one-label parents (a
/// sync's published and pending ids). An older generation's recovery row is read only by its id (WP5b §3).
/// Every index loaded (`Records::idx_read`): the 8 overlay pages and the base patches.
pub const ALL_IDX: u16 = (1 << (BASE_IDX + 1)) - 1;

pub fn try_load_with(extra: &[&str]) -> Result<Records, &'static str> {
    let mut r = try_load_light()?;
    let gen = r.pc.as_ref().map_or(0, |p| p.venue_gen);
    let mut ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut live = 0u8;
    for i in 0..=BASE_IDX {
        let listed = read_index(i, gen)?;
        if i < BASE_IDX {
            live |= ((!listed.is_empty()) as u8) << i;
        }
        ids.extend(listed);
    }
    // W2c: the generation in flight's live rows are rows of the table too (enumerated from its own page indices)
    if let Some(t) = r.vt.clone() {
        let (old, raw) = read_old_pages(&t)?;
        r.old_idx = raw;
        ids.extend(old.iter().map(|(id, _)| id.clone()));
        r.old_lists = Some(old);
    }
    for id in extra {
        ids.insert(id.to_string());
        if let Some(p) = dispatch::label_parent(id) {
            ids.insert(p.to_string());
        }
    }
    (r.idx_read, r.idx_live, r.plach) = (ALL_IDX, Some(live), read_plach()?);
    load_rows(&mut r, ids)?;
    Ok(r)
}

/// `try_load_with` no extra id: the records with the table this account enumerates.
pub fn try_load() -> Result<Records, &'static str> {
    try_load_with(&[])
}

/// 5d: `pc`'s fixed `oneclick` slot (absent = the compiled slot), for the 1Click path when the
/// owner set no config of their own. A `pc` this code can't read (a later layout after a
/// downgrade) fails closed without a panic: a slot with no key, so every quote is refused (the
/// funding re-check in `on_chain_mid` reads this too and holds the route cleanly).
pub fn oneclick_slot() -> OneClickSlot {
    match read::<Pc>(K_PC) {
        Ok(Some(pc)) => pc.oneclick,
        Ok(None) => OneClickSlot::compiled(),
        Err(_) => {
            let mut s = OneClickSlot::compiled();
            s.set_keys(&[]);
            s
        }
    }
}

/// 5d: the effective home chains (`pc`'s fixed `home` slot; absent = the compiled list). A `pc`
/// this code can't read fails closed: no home chain.
pub fn home_chains() -> Vec<String> {
    match read::<Pc>(K_PC) {
        Ok(Some(pc)) => pc.home.list(),
        Ok(None) => COMPILED_HOME.iter().map(|c| c.to_string()).collect(),
        Err(_) => vec![],
    }
}

/// `try_load` for the views: a record this code can't read is E_STATE there.
pub fn load() -> Records {
    try_load().unwrap_or_else(|_| fail("E_STATE"))
}

/// Writes what changed between `old` and `new`, and only that (all writes at the end, S15).
/// WP5b: over every key `new` knows (a key `old` didn't read is written as `new` holds it), plus the parent flags
/// the write adds. A record set that read no venue row writes none: a venue atom changed there is E_STATE.
pub fn save(old: &Records, new: &Records) {
    save_encoded(old, new, &old.keyed(), new.encoded_over(old));
}

/// `save` with `old`'s keyed encoding and `new`'s write over it already taken (`Encoded`: a sync takes them once).
fn save_encoded(old: &Records, new: &Records, o: &Keyed, w: Encoded) {
    #[cfg(test)]
    SAVES.with(|s| s.set(s.get() + 1));
    let venues = |r: &Records| -> Vec<(ItemKey, Val)> {
        r.pc.as_ref()
            .map_or(vec![], |p| p.atoms.iter().filter(|(k, _)| k.section == S_VENUES).cloned().collect())
    };
    if new.venues_read.is_none() && venues(old) != venues(new) {
        fail("E_STATE");
    }
    // WP5b W2 tripwire: a row that changed is listed, before and after, only in an index this write loaded (so the
    // index is rewritten with it; one not loaded is never touched)
    #[cfg(test)]
    {
        let (a, b) = (venues(old), venues(new));
        // an index of another generation than the write's is never rewritten (W2c: a transition leaves its
        // `from` indices as they are; the moved entries there are skipped by `Vt::moved`)
        let same = old.pc.as_ref().map(|p| p.venue_gen) == new.pc.as_ref().map(|p| p.venue_gen);
        let gone = a.iter().filter(|x| !b.contains(x)).map(|(k, v)| (k, old.index_of(v).filter(|_| same)));
        for (k, i) in gone.chain(b.iter().filter(|x| !a.contains(x)).map(|(k, v)| (k, new.index_of(v)))) {
            assert!(
                i.is_none_or(|i| new.idx_read & (1 << i) != 0),
                "WP5b tripwire: row {} changed on index {i:?}, which this write didn't load",
                k.key
            );
        }
    }
    let Encoded { keys, flags } = w;
    for (k, n) in keys {
        if o.get(&k) != Some(&n) {
            match n {
                Some(v) => env::storage_write(&k, &v),
                None => env::storage_remove(&k),
            };
        }
    }
    for k in flags {
        env::storage_write(&k, &[RECORD_V1]);
    }
}

/// The storage growth a sync's deposit must pay (§7.1 L7: the account's NEAR never pays for a
/// sync): what the account itself paid for and a sync frees is no credit for anything else the
/// sync stores (5c review N3, re-check Nit 1): a consent in `oa`, the owner's own `1c`, and `po`
/// (follow, the overrides and their bounds, which a sync shrinks when it clears or
/// supersedes a bound). Per record, so one's shrink never offsets another's growth.
/// Over `old`'s keyed encoding `o` and the write `w` (`Encoded`).
fn sync_growth(o: &Keyed, w: &Encoded) -> i64 {
    let paid_by_account = [K_OA, K_PO, crate::intents::K_ONECLICK];
    let none = None;
    let bytes = |k: &[u8]| w.keys.iter().find(|(x, _)| x.as_slice() == k).map_or(&none, |(_, v)| v);
    let freed: i64 = paid_by_account
        .iter()
        .map(|k| (record_bytes(k, o.get(*k).unwrap_or(&none)) - record_bytes(k, bytes(k))).max(0))
        .sum();
    growth_of(o, w) + freed
}

/// The fixed allocation (plan §3.3 storage rules): `px` at full size, `pc` with its fixed slots and
/// `ps`, so every later restriction writes in place. Paid only by the factory, at `init` or through
/// `request_allocation` / `allocate_config` (WP8/WP11 wire the callers); refused while one exists.
pub fn allocate(creation_fee: u16, platform_paid: u128) -> Result<(), &'static str> {
    let old = try_load_light().map_err(|_| "E_STATE")?;
    if old.px.is_some() {
        return Err("E_ALLOCATED");
    }
    let mut new = old.clone();
    new.px = Some(Px::empty(platform_paid));
    new.pc = Some(old.pc.clone().unwrap_or_else(|| Pc::compiled(creation_fee)));
    new.ps = Some(old.ps.unwrap_or(0));
    save(&old, &new);
    Ok(())
}

/// Fresh allocation for `init_platform`: writes `K_PX`, `K_PC`, `K_PS` directly without scanning
/// empty platform storage.
pub fn allocate_fresh(creation_fee: u16, platform_paid: u128) {
    let enc_px = near_sdk::borsh::to_vec(&Px::empty(platform_paid)).unwrap_or_else(|_| fail("E_STATE"));
    let enc_pc =
        near_sdk::borsh::to_vec(&Pc::compiled(creation_fee).fixed()).unwrap_or_else(|_| fail("E_STATE"));
    env::storage_write(K_PX, &enc_px);
    env::storage_write(K_PC, &enc_pc);
    env::storage_write(K_PS, &0u64.to_le_bytes());
}

/// UNR-D-01 (2A): self-fund the fixed platform allocation (`platform_paid = 0`) and relayer role seed
/// from `budget` (attached deposit + liquid surplus above headroom). Returns `false` leaving state
/// unchanged if already allocated or `budget` cannot cover the fixed allocation.
pub(crate) fn self_allocate(creation_fee: u16, budget: u128, relayers: &[near_sdk::PublicKey]) -> bool {
    let Ok(old) = try_load_light() else { return false };
    if old.px.is_some() {
        return false;
    }
    let byte = env::storage_byte_cost().as_yoctonear();
    let before = env::storage_usage();
    if allocate(creation_fee, 0).is_err() {
        return false;
    }
    let used = (env::storage_usage().saturating_sub(before) as u128).saturating_mul(byte);
    if used > budget {
        if let Ok(cur) = try_load_light() {
            save(&cur, &old);
        }
        return false;
    }
    let rl_missing = roles::seed(&mut roles::stored(), relayers, budget - used);
    event(
        "config_allocated",
        &format!("{{\"platform_paid\":\"0\",\"self_paid\":\"{used}\",\"rl_missing\":{rl_missing}}}"),
    );
    true
}

/// `oa`'s bytes with `c` stored (the `Oa::store` rules), or None when it isn't stored. Reads `oa`
/// only, tolerantly.
pub(crate) fn consent_bytes(c: Consent) -> Option<Vec<u8>> {
    let mut oa = read_oa();
    if !oa.store(c) {
        return None;
    }
    near_sdk::borsh::to_vec(&oa).ok()
}

/// Stores an owner consent (the carried `accept` or `owner_accept_config`, both wired in
/// `controls`). It reads and writes `oa` only, and never panics on stored state, so an owner's
/// call never fails because of a consent (review m6).
pub fn store_consent(c: Consent) -> bool {
    consent_bytes(c).map(|b| env::storage_write(K_OA, &b)).is_some()
}

/// The names of the pages in mask `pages`, in the compiled order.
fn page_names(pages: u32) -> Vec<&'static str> {
    (0..N_PAGES).filter(|p| pages & (1 << p) != 0).map(|p| PAGES[p]).collect()
}

/// The factory read of the pages `pages` (bit per page; 0 = the restrictions read) and its callback, for
/// `sync_platform_config` and for the sync an `owner_accept_config` starts with the call's 1 yocto (5c).
/// `deposit` is what the callback may spend on storage growth.
/// W2c (CTO ruling 24 Nov 21:14Z): the read is `get_platform_pages_gen`, the overlay pages at this account's own
/// generation while a transition is in flight (frozen there once the factory has started another), at the current one
/// otherwise; its `venue_gen` names the factory's current one. The callback learns which it asked.
pub(crate) fn start_sync(deposit: u128, pages: u32) {
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct PagesQuery<'a> {
        pages: &'a [&'static str],
        venue_gen: Option<u32>,
    }
    let names = page_names(pages);
    let view_gas = VIEW_GAS_BASE + VIEW_GAS_PAGE * names.len() as u64;
    // a transition in flight: its target is `pc.venue_gen` (an unreadable record reads as none: the sync refuses)
    let at = match read::<Vt>(K_VT) {
        Ok(Some(_)) => read_pc().ok().flatten().map(|p| p.venue_gen),
        _ => None,
    };
    Promise::new(crate::upgrade::factory_id())
        .function_call(
            "get_platform_pages_gen",
            near_sdk::serde_json::to_vec(&PagesQuery { pages: &names, venue_gen: at })
                .unwrap_or_else(|_| fail("E_JSON")),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(view_gas),
        )
        .then(Promise::new(env::current_account_id()).function_call_weight(
            "on_platform_pages",
            near_sdk::borsh::to_vec(&(U128(deposit), &names, at)).unwrap_or_else(|_| fail("E_STATE")),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_SYNC_CB),
            GasWeight(1),
        ))
        .detach();
}

/// `sync_platform_config`'s optional `{"pages": [name, ...]}` (§1.4): no input, no `pages` or `null` = every
/// page; `[]` = the restrictions read. A name outside the compiled namespace or a duplicate is E_PAGES_ARG.
fn pages_arg(input: Option<Vec<u8>>) -> u32 {
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Args {
        #[serde(default)]
        pages: Option<Vec<String>>,
    }
    let Some(i) = input.filter(|i| !i.is_empty()) else {
        return ALL_PAGES;
    };
    let a: Args = near_sdk::serde_json::from_slice(&i).unwrap_or_else(|_| fail("E_PAGES_ARG"));
    let mut m = 0u32;
    for n in a.pages.as_deref().unwrap_or(&[]) {
        let b = 1 << page_code(n).unwrap_or_else(|| fail("E_PAGES_ARG"));
        if m & b != 0 {
            fail("E_PAGES_ARG");
        }
        m |= b;
    }
    if a.pages.is_none() {
        ALL_PAGES
    } else {
        m
    }
}

fn event(name: &str, data: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{data}}}"
    ));
}

/// One `config_fields_ignored` per sync, when an accepted restriction carried fields this code
/// doesn't know (ignored: a restriction only narrows). Not a refusal: the item applied.
pub fn ignored_event_data(items: &[(String, Vec<String>)]) -> String {
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Item<'a> {
        item: &'a str,
        fields: &'a [String],
    }
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct List<'a> {
        items: Vec<Item<'a>>,
    }
    let list: Vec<Item<'_>> = items.iter().map(|(i, f)| Item { item: i, fields: f }).collect();
    let s = near_sdk::serde_json::to_string(&List { items: list }).unwrap_or_else(|_| fail("E_JSON"));
    if s.len() > MAX_IGNORED_BYTES {
        format!("{{\"items\":{},\"truncated\":true}}", items.len())
    } else {
        s
    }
}

fn sync_refused(reason: &str) {
    event("config_sync_refused", &format!("{{\"reason\":\"{reason}\"}}"));
}

/// The one `config_synced` event of a sync (plan §5.9, E1): item lists, or counts plus
/// `truncated: true` past 8 KiB.
pub fn synced_event_data(r: &Report) -> String {
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct PendingEv<'a> {
        item: &'a str,
        eta_ns: String,
    }
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct RefusedEv<'a> {
        item: &'a str,
        reason: &'static str,
    }
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Lists<'a> {
        applied: &'a [String],
        pending: Vec<PendingEv<'a>>,
        dropped: &'a [String],
        refused: Vec<RefusedEv<'a>>,
        consents_applied: &'a [&'static str],
        consents_dropped: &'a [&'static str],
        superseded: &'a [String],
        cleared: &'a [String],
        venues_off: &'a [String],
        venues_on: &'a [String],
        venues_gate_idx: &'a [String],
    }
    #[derive(near_sdk::serde::Serialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Trunc {
        applied: usize,
        pending: usize,
        dropped: usize,
        refused: usize,
        consents_applied: usize,
        consents_dropped: usize,
        superseded: usize,
        cleared: usize,
        venues_off: usize,
        venues_on: usize,
        venues_gate_idx: usize,
        truncated: bool,
    }
    let lists = near_sdk::serde_json::to_string(&Lists {
        applied: &r.applied,
        pending: r.pending.iter().map(|(i, eta)| PendingEv { item: i, eta_ns: eta.to_string() }).collect(),
        dropped: &r.dropped,
        refused: r.refused.iter().map(|(i, why)| RefusedEv { item: i, reason: why }).collect(),
        consents_applied: &r.consents_applied,
        consents_dropped: &r.consents_dropped,
        superseded: &r.superseded,
        cleared: &r.cleared,
        venues_off: &r.venues_off,
        venues_on: &r.venues_on,
        venues_gate_idx: &r.venues_gate_idx,
    })
    .unwrap_or_else(|_| fail("E_JSON"));
    let body = if lists.len() > MAX_EVENT_LIST_BYTES {
        near_sdk::serde_json::to_string(&Trunc {
            applied: r.applied.len(),
            pending: r.pending.len(),
            dropped: r.dropped.len(),
            refused: r.refused.len(),
            consents_applied: r.consents_applied.len(),
            consents_dropped: r.consents_dropped.len(),
            superseded: r.superseded.len(),
            cleared: r.cleared.len(),
            venues_off: r.venues_off.len(),
            venues_on: r.venues_on.len(),
            venues_gate_idx: r.venues_gate_idx.len(),
            truncated: true,
        })
        .unwrap_or_else(|_| fail("E_JSON"))
    } else {
        lists
    };
    format!(
        "{{\"seq\":\"{}\",\"mode\":{},\"rl_missing\":{},{}",
        r.seq,
        crate::jstr(r.mode),
        r.rl_missing,
        &body[1..]
    )
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct PendingItemView {
    pub item: String,
    pub eta_ns: U64,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct OverrideView {
    pub target: String,
    pub state: String,
    pub bound_seq: Option<U64>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct ConsentView {
    pub section: String,
    pub hash: String,
    pub explicit: bool,
    pub clear_oneclick: bool,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct RestrictionsView {
    pub venues_off: Vec<String>,
    pub features_off: Vec<String>,
    pub keys_refused: Vec<u16>,
    pub limits: Vec<String>,
    pub venue_patches: u8,
    pub programs_removed: u8,
    pub taxed_added: Vec<String>,
    pub fee_keys_removed: u8,
    pub cosign_keys_removed: Vec<u8>,
    pub cosign_k_min: u8,
    pub cosign_max_age: Option<u32>,
}

/// One compiled page and the `seq` of the read that last applied it (0 = never; §2.1: it lags while the
/// factory's `changed` for it is higher).
#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct PageReadView {
    pub name: String,
    pub read: U64,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct PlatformStateView {
    /// The highest factory `seq` this account has seen (`ps`).
    pub seq: U64,
    /// The `seq` of the read that last changed the applied config.
    pub applied_seq: U64,
    /// The fixed allocation exists (restrictions write in place).
    pub allocated: bool,
    pub platform_paid: U128,
    pub follow: bool,
    /// The platform's co-signing switch as applied (`cosign.relayer.on`, off by default; C70-26).
    pub cosign: bool,
    pub pending: Vec<PendingItemView>,
    pub vetoes: Vec<String>,
    pub overrides: Vec<OverrideView>,
    pub restrictions: RestrictionsView,
    pub consents: Vec<ConsentView>,
    pub fee_bps: u16,
    pub fee_records: u8,
    pub features_on: Vec<String>,
    pub oneclick: OneClickConfig,
    pub oneclick_tombstones: u16,
    pub home: Vec<String>,
    /// C70-44: the index generations this account applies (overlay venues, relayer additions).
    pub venue_gen: u32,
    pub relayer_gen: u32,
    /// C70-77: every compiled page, in order, with its `read` seq.
    pub pages: Vec<PageReadView>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct VenueView {
    pub id: AccountId,
    pub index: u16,
    #[serde(flatten)]
    pub spec: VenueSpec,
    /// 5d review nit 2: a dispatch can trade through it. False for an overlay entry until its
    /// callbacks carry a frozen spec (5e): a trade through it is E_BAD_DEX, as 1.6.0.
    /// `get_effective_venues` is the table every dispatch-time check reads.
    pub dispatchable: bool,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct LimitView {
    pub name: String,
    pub value: U128,
    pub default: U128,
    pub floor: U128,
    pub ceiling: U128,
    /// Checked at every fire (else only at placement or entry).
    pub live: bool,
    pub restricted: bool,
}

pub(crate) const OVR_NAMES: [&str; 4] = ["platform", "owner_on", "owner_off", "device_off"];

/// The flags a venue row has on, in the order events name them.
const VENUE_FLAGS: [&str; 4] = ["enabled", "orderable", "chain_leg", "relayer"];

fn row_flags(s: &VenueSpec) -> [bool; 4] {
    [s.enabled, s.orderable, s.chain_leg, s.relayer]
}

/// One row of `get_effective_venues` (5d, requirement A): a base venue entry and the four flags
/// exactly as every dispatch-time check reads them.
#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct EffectiveVenueView {
    /// The table entry: the venue itself, or for a factory family (`matches: "label"`) the factory
    /// whose one-label tokens trade (Shards, token-held curves).
    pub id: AccountId,
    /// Its venue index (the base table's position; `px` / `po` are keyed by it).
    pub index: u16,
    pub family: crate::msg::DexKind,
    /// `"exact"`: the venue is `id`; `"label"`: any account `<label>.<id>` with one label.
    pub matches: String,
    pub enabled: bool,
    pub orderable: bool,
    pub chain_leg: bool,
    pub relayer: bool,
    pub max_gas_tgas: u32,
    pub leg2_min_gas_tgas: u32,
    /// 5e review M2: a removed overlay entry's recovery-only row (every flag off; recovery, claims
    /// and cancels resolve it; no override reaches it). Back only when the platform lists it again.
    pub removed: bool,
}

/// A venue flag's gate in `px` + `po` at table index `i` (`Effective::compose`'s rule): 2 the owner's allow-override
/// forces it on, 1 the row's own flag passes, 0 switched off (a restriction, a Plach program-removal overflow, an
/// owner's or the device's switch-off of `enabled`).
fn gates(px: &Px, po: &Po, i: usize) -> [u8; 4] {
    let ovr = po.venue(i);
    std::array::from_fn(|f| gate_of(ovr, f, px.venue_off(i, f)))
}

/// WP5b W2 (CTO rulings 24 Nov 15:42Z, 19:00Z): the gates a sync moved on overlay pages it didn't load, named by table
/// index with no row, index or page read (`venues_gate_idx`): each index whose gates (`gates`) moved, as
/// `<index>:<flag>=<gate>+<flag>=<gate>`, each moved flag with its new gate. The rows the sync loaded are named by id
/// (`venues_switched`), so their indices are left out here. The row's own flag isn't read, so the event says what
/// moved (the gate) and never what the row makes of it: a gate 2 -> 1 (an owner's allow cleared) over a row kept on
/// is no switch-off.
fn gate_idx(old: &Records, new: &Records) -> Vec<String> {
    let px0 = Px::empty(0);
    let po0 = Po::default();
    // W2c: a record set's overlay spaces by generation, each index's gates in it: the current one (`px` + `po` at
    // table index 32 + idx) and the one in flight (`Vt::off` + `po`'s in-flight slots, at `Vt::index`; an index a
    // landed page moved is no row there). A gate is compared within one generation present on both sides, so a
    // transition's start (which moves the current space into flight) names nothing, nor does its completion (whose
    // rows turn into recovery rows, named by id), nor an adopt
    let gates_at = |r: &Records, g: u32, idx: u8| -> Option<(usize, [u8; 4])> {
        let (px, po) = (r.px.as_ref().unwrap_or(&px0), r.po.as_ref().unwrap_or(&po0));
        if r.pc.as_ref().map_or(0, |p| p.venue_gen) == g {
            let i = BASE_SLOTS + idx as usize;
            return Some((i, gates(px, po, i)));
        }
        let t = r.vt.as_ref().filter(|t| t.from == g && !t.moved(idx))?;
        let ovr = po.venue(OLD_SLOT0 + idx as usize);
        Some((t.index(idx), std::array::from_fn(|f| gate_of(ovr, f, t.venue_off(idx as usize, f)))))
    };
    let gens = |r: &Records| -> Vec<u32> {
        r.pc.iter().map(|p| p.venue_gen).chain(r.vt.iter().map(|t| t.from)).collect()
    };
    let cur = new.pc.as_ref().map_or(0, |p| p.venue_gen);
    let (ga, gb) = (gens(old), gens(new));
    // the moved gates on indices of no loaded page; most syncs, init among them, have none, so the loaded rows are
    // gathered only when one did
    let mut moved = vec![];
    // UNR-D-23: only overlay pages loaded at `cur` correspond to gen `cur` slots
    let cur_idx_read = if new.idx_gen.is_none_or(|ig| ig == cur) { new.idx_read } else { 0 };
    for g in ga.iter().filter(|g| gb.contains(g)) {
        for idx in 0..OVERLAY_SLOTS as u8 {
            if *g == cur && cur_idx_read & (1 << (overlay_page(idx) - PG_OVERLAY)) != 0 {
                continue;
            }
            if let (Some((_, a)), Some((i, b))) = (gates_at(old, *g, idx), gates_at(new, *g, idx)) {
                if a != b {
                    moved.push((*g, idx, i, a, b));
                }
            }
        }
    }
    if moved.is_empty() {
        return vec![];
    }
    // the loaded rows, by (generation, index): named by id (`venues_switched`), so left out here
    let held: std::collections::BTreeSet<(u32, u8)> = [old, new]
        .iter()
        .flat_map(|r| {
            let g = r.pc.as_ref().map_or(0, |p| p.venue_gen);
            let from = r.vt.as_ref().map_or(g, |t| t.from);
            r.pc.iter().flat_map(|p| p.atoms.iter()).filter_map(move |(k, v)| match v {
                _ if k.section != S_VENUES => None,
                Val::Venue(Some(s)) => s.idx.map(|i| (g, i)),
                Val::Old(s) => s.idx.map(|i| (from, i)),
                Val::Gone(x) => Some((x.gen, x.idx)),
                _ => None,
            })
        })
        .collect();
    let mut out = vec![];
    for (g, idx, i, a, b) in moved {
        if held.contains(&(g, idx)) {
            continue;
        }
        let flags: Vec<String> =
            (0..4).filter(|f| a[*f] != b[*f]).map(|f| format!("{}={}", VENUE_FLAGS[f], b[f])).collect();
        out.push(format!("{i}:{}", flags.join("+")));
    }
    out
}

/// A flag's gate from an index's override and its switch-off of that flag (`gates`' rule).
fn gate_of(ovr: u8, f: usize, off: bool) -> u8 {
    match ovr {
        OVR_OWNER_ON => 2,
        OVR_OWNER_OFF | OVR_DEVICE_OFF if f == VF_ENABLED => 0,
        _ => (!off) as u8,
    }
}

impl TradingAccount {
    /// 5d (requirement B): the venues whose effective flags go off (and back on) between two
    /// record sets, as `<id>:<flag>+<flag>`, from the same table the dispatch checks read. 5e: rows
    /// are matched by id (overlay rows come and go; a row in one table only is not a switch). 5e
    /// review M2: a removed overlay entry stays as a recovery row, so its removal is named here
    /// (every flag it had on), and so is a listing again.
    fn venues_switched(&self, old: &Records, new: &Records) -> (Vec<String>, Vec<String>) {
        let f = self.facts();
        let rows = |r: &Records| dispatch::table(&Effective::new(r, f.creation_fee), &f);
        let (a, b) = (rows(old), rows(new));
        // each id's first row in `old`'s table, by id (one lookup per row of `new`'s, never a scan of `old`'s)
        let mut by_id: std::collections::BTreeMap<&str, _> = Default::default();
        for x in &a {
            by_id.entry(x.id.as_str()).or_insert(x);
        }
        let mut off = vec![];
        let mut on = vec![];
        for (x, y) in b.iter().filter_map(|y| by_id.get(y.id.as_str()).map(|x| (*x, y))) {
            let (fx, fy) = (row_flags(&x.spec), row_flags(&y.spec));
            let names = |pick: &dyn Fn(bool, bool) -> bool| -> Vec<&str> {
                (0..4).filter(|i| pick(fx[*i], fy[*i])).map(|i| VENUE_FLAGS[i]).collect()
            };
            let went_off = names(&|was, now| was && !now);
            let came_on = names(&|was, now| !was && now);
            if !went_off.is_empty() {
                off.push(format!("{}:{}", y.id, went_off.join("+")));
            }
            if !came_on.is_empty() {
                on.push(format!("{}:{}", y.id, came_on.join("+")));
            }
        }
        (off, on)
    }

    fn facts(&self) -> Facts<'_> {
        Facts {
            base: &self.dex_allowlist,
            creation_fee: self.fee.fee_bps,
            creation_recipient: &self.fee.fee_recipient,
        }
    }

    /// The sync callback's body (testable without promises) for a read of the pages `asked` (bit per page): parse, the stale-`seq` rule,
    /// then the widest mode the deposit pays for (C1: the account's NEAR never pays for a sync).
    #[cfg(test)]
    pub(crate) fn apply_platform_pages(&mut self, raw: &[u8], asked: u32, deposit: u128) {
        self.apply_platform_pages_at(raw, asked, None, deposit);
    }

    /// `apply_platform_pages` of a read whose overlay pages were asked at venue generation `at` (W2c; None: the
    /// current one).
    pub(crate) fn apply_platform_pages_at(&mut self, raw: &[u8], asked: u32, at: Option<u32>, deposit: u128) {
        self.apply_config_with(raw, Some(asked), at, deposit, false, load_for_sync);
    }

    /// `apply_platform_pages`, or (`created`, WP8; `asked` None: the pages `init`'s read carries) `init`'s:
    /// an account created under the config takes its widenings at once (plan §3.6: no 72 h), as a second
    /// run in which every pending widening is past its wait. Only a fee raise could wait longer, and
    /// `init`'s fee is the creation fee, which no published fee passes (`over_ceiling`). Returns the pages
    /// the sync applied (a full sync's; 0 when it was refused or ran short).
    #[cfg(test)]
    pub(crate) fn apply_config(
        &mut self,
        raw: &[u8],
        asked: Option<u32>,
        deposit: u128,
        created: bool,
    ) -> u32 {
        self.apply_config_with(raw, asked, None, deposit, created, load_for_sync)
    }

    pub(crate) fn apply_config_init(&mut self, raw: &[u8], deposit: u128) -> (u32, Vec<(String, u8)>) {
        self.apply_config_inner(raw, None, None, deposit, true, load_for_init)
    }

    /// `apply_config` with the records loaded by `load` (`load_for_sync`; the tests' load-everything reference).
    pub(crate) fn apply_config_with(
        &mut self,
        raw: &[u8],
        asked: Option<u32>,
        at: Option<u32>,
        deposit: u128,
        created: bool,
        load: fn(&parse::Published, &Facts) -> Result<Records, &'static str>,
    ) -> u32 {
        self.apply_config_inner(raw, asked, at, deposit, created, load).0
    }

    fn apply_config_inner(
        &mut self,
        raw: &[u8],
        asked: Option<u32>,
        at: Option<u32>,
        deposit: u128,
        created: bool,
        load: fn(&parse::Published, &Facts) -> Result<Records, &'static str>,
    ) -> (u32, Vec<(String, u8)>) {
        let facts = self.facts();
        let published = match parse::parse(raw, asked, &facts) {
            Ok(p) => parse::Published { asked_gen: at, ..p },
            Err(why) => {
                sync_refused(why);
                return (0, vec![]);
            }
        };
        let old = match load(&published, &facts) {
            Ok(r) => r,
            Err(why) => {
                sync_refused(why);
                return (0, vec![]);
            }
        };
        // S10 / rule 2: an older read never lands over a newer one
        if old.ps.is_some_and(|s| published.seq < s) {
            sync_refused("stale_seq");
            return (0, vec![]);
        }
        // `rl` and the relayer role set, read once for the run, the seed and the slots it learns
        let members = if created { vec![] } else { crate::relayer_keys_or_empty() };
        let mut rl = if created { roles::empty_stored() } else { roles::stored() };
        let custom_intents_busy = if created { false } else { controls::custom_intents_busy() };
        let rl_val = rl.rl();
        let relayer_keys: Vec<String> = members.iter().map(String::from).collect();
        let cx_at = |now: u64, rl_next| Ctx {
            now,
            facts,
            rl: rl_next,
            relayer_keys: relayer_keys.clone(),
            custom_intents_busy,
        };
        let cx = cx_at(env::block_timestamp(), rl_val.clone());
        let cx_later = if created { Some(cx_at(u64::MAX, rl_val.clone())) } else { None };
        let run = |mode: Mode| {
            let (new, rep) = machine::run(&cx, &old, &published, mode);
            let Some(cx_later) = cx_later.as_ref() else {
                return (new, rep);
            };
            // the second run reads `rl` as the first left it (a generation rebase moves its slots)
            let rebased;
            let cx2 = match &rep.rl_rebase {
                Some(s) => {
                    rebased = cx_at(u64::MAX, roles::rebased(&cx_later.rl, s));
                    &rebased
                }
                None => cx_later,
            };
            let (mut new, mut later) = machine::run(cx2, &new, &published, mode);
            later.rl_rebase = later.rl_rebase.or(rep.rl_rebase);
            for s in rep.relayer_slots {
                if !later.relayer_slots.iter().any(|(k, _)| k == &s.0) {
                    later.relayer_slots.push(s);
                }
            }
            let mut applied = rep.applied;
            for a in std::mem::take(&mut later.applied) {
                if !applied.contains(&a) {
                    applied.push(a);
                }
            }
            later.applied = applied;
            // an item the second run armed (the first refused it for `pq`'s room) waits from now
            let eta = |k: &ItemKey| cx.now.saturating_add(widen_delay(k));
            for e in new.pq.items.iter_mut() {
                e.eta = e.eta.min(eta(&e.key));
            }
            for (name, at) in later.pending.iter_mut() {
                if let Some(e) = new.pq.items.iter().find(|e| item_name(&e.key) == *name) {
                    *at = e.eta;
                }
            }
            (new, later)
        };
        let byte_cost = env::storage_byte_cost().as_yoctonear();
        // `old`'s encoding, and each candidate's write over it, taken once (`Encoded`)
        let o = old.keyed();
        let paid = |w: &Encoded| {
            let g = sync_growth(&o, w);
            g <= 0 || (g as u128).saturating_mul(byte_cost) <= deposit
        };
        // `pq`'s bound (Q-G: `pc` is fixed and has none on the account)
        let sized = |w: &Encoded| w.keys[1].1.as_ref().map_or(0, Vec::len) <= MAX_PQ_BYTES;
        // the widest mode the deposit (and the record bounds) allow: everything, narrowing only,
        // or restrictions only in the fixed allocation
        let (new, rep) = run(Mode::Full);
        let w = new.encoded_over(&old);
        let reason = if !sized(&w) { "size" } else { "deposit" };
        let mut done = (sized(&w) && paid(&w)).then_some((new, rep, w));
        for mode in [Mode::NarrowOnly(reason), Mode::RestrictOnly(reason)] {
            if done.is_some() {
                break;
            }
            let (new, rep) = run(mode);
            let w = new.encoded_over(&old);
            if sized(&w) && paid(&w) {
                done = Some((new, rep, w));
            }
        }
        let Some((new, mut rep, w)) = done else {
            sync_refused("deposit");
            return (0, vec![]);
        };
        (rep.venues_off, rep.venues_on) = self.venues_switched(&old, &new);
        rep.venues_gate_idx = gate_idx(&old, &new);
        let records_delta = sync_growth(&o, &w);
        let records_cost = (records_delta.max(0) as u128).saturating_mul(byte_cost);
        save_encoded(&old, &new, &o, w);
        let rl_growth: i64 = if !created {
            // C70-44: a relayer generation rebase moves `rl`'s slots in place, before the seed and the slots
            // learned read them
            if let Some(s) = &rep.rl_rebase {
                roles::rebase(&mut rl, s);
            }
            // 5d2 (review Minor): relayer keys installed before 1.7.0 get their `rl` entries when the
            // deposit pays for them beyond the records' growth (never unpaid), then
            // 5d review M1: an installed relayer key's slot this sync named, written in place
            let rl_before = env::storage_usage();
            rep.rl_missing = roles::seed(&mut rl, &members, deposit.saturating_sub(records_cost));
            let rl_growth = env::storage_usage().saturating_sub(rl_before) as i64;
            roles::learn(&mut rl, &rep.relayer_slots);
            rl_growth
        } else {
            0
        };
        if !created {
            if let Some(mut px) = new.px.clone() {
                let total_delta = records_delta.saturating_add(rl_growth);
                let next_sync_paid = if total_delta >= 0 {
                    px.sync_paid_bytes.saturating_add(total_delta.min(u32::MAX as i64) as u32)
                } else {
                    px.sync_paid_bytes.saturating_sub((-total_delta).min(u32::MAX as i64) as u32)
                };
                if next_sync_paid != px.sync_paid_bytes {
                    px.sync_paid_bytes = next_sync_paid;
                    env::storage_write(
                        K_PX,
                        &near_sdk::borsh::to_vec(&px).unwrap_or_else(|_| fail("E_STATE")),
                    );
                }
            }
        }
        // UNR-G-02: only lift the post-Phase-4 Q5 abort lock after ALL 8 NARROWING_PAGES have been
        // read in a Full sync (either recorded in `pc.read` or read in this sync via `rep.read`), so
        // permissionless `pages: []` / RestrictOnly calls cannot clear `K_CLOSE = [0]` with zero pages.
        if !created
            && new.px.is_some()
            && new.pc.as_ref().is_some_and(|pc| {
                (0..model::N_PAGES)
                    .filter(|p| model::NARROWING_PAGES & (1u32 << p) != 0)
                    .all(|p| pc.read[p] > 0 || rep.read & (1u32 << p) != 0)
            })
        {
            crate::close::clear_abort_lock();
        }
        event("config_synced", &synced_event_data(&rep));
        if !published.ignored.is_empty() {
            event("config_fields_ignored", &ignored_event_data(&published.ignored));
        }
        if !rep.consents_dropped.is_empty() {
            let s = near_sdk::serde_json::to_string(&rep.consents_dropped).unwrap_or_default();
            event("config_consent_dropped", &format!("{{\"sections\":{s}}}"));
        }
        (rep.read, rep.relayer_slots)
    }
}

#[near]
impl TradingAccount {
    /// Plan §3.3, C70-77 §1.4: permissionless and payable. `{"pages": [name, ...]}` (optional; absent = all
    /// 20, `[]` = the restrictions only): reads `factory.get_platform_pages({pages})` (the restriction set
    /// rides in every read) and applies it in the callback. A page not asked stays as applied. Storage
    /// growth is paid by the attached deposit only; the excess stays with the account. Refused before the
    /// read below 150 TGas (S16), and for a page name outside the compiled namespace or a duplicate
    /// (E_PAGES_ARG).
    #[payable]
    pub fn sync_platform_config(&mut self) {
        crate::close::assert_not_closing();
        if env::prepaid_gas() < Gas::from_tgas(MIN_SYNC_GAS) {
            fail("E_SYNC_GAS");
        }
        let pages = pages_arg(env::input());
        start_sync(env::attached_deposit().as_yoctonear(), pages);
    }

    /// The sync callback. Never panics on factory data: an unreadable read, or one over R + n x P + the
    /// envelope (`parse::max_read_bytes`), refuses the sync with an event (FR1); a page too large or bad
    /// is refused by name and stays unread; bad items are refused one by one (FR2).
    #[private]
    pub fn on_platform_pages(
        &mut self,
        #[serializer(borsh)] deposit: U128,
        #[serializer(borsh)] pages: Vec<String>,
        #[serializer(borsh)] venue_gen: Option<u32>,
    ) {
        if crate::close::is_closing() {
            sync_refused("closing");
            return;
        }
        let asked = pages.iter().filter_map(|n| page_code(n)).fold(0u32, |m, p| m | 1 << p);
        match env::promise_result_checked(0, parse::max_read_bytes(asked.count_ones() as usize)) {
            Ok(raw) => self.apply_platform_pages_at(&raw, asked, venue_gen, deposit.0),
            Err(PromiseError::TooLong(_)) => sync_refused("too_large"),
            Err(_) => sync_refused("factory_unreadable"),
        }
    }

    /// Plan §3.3 views: the applied version, follow, pending items with their eta, vetoes,
    /// overrides, restrictions and consents.
    pub fn get_platform_state(&self) -> PlatformStateView {
        let r = try_load_light().unwrap_or_else(|_| fail("E_STATE"));
        let f = self.facts();
        let e = Effective::new(&r, f.creation_fee);
        let px = &e.px;
        let mut venues_off = vec![];
        for i in 0..VENUE_SLOTS {
            let flags: Vec<&str> = ["enabled", "orderable", "chain_leg", "relayer"]
                .iter()
                .enumerate()
                .filter(|(fl, _)| px.venue_off(i, *fl))
                .map(|(_, n)| *n)
                .collect();
            if !flags.is_empty() {
                venues_off.push(format!("{i}:{}", flags.join("+")));
            }
        }
        let mut overrides = vec![];
        let ovr = |kind: u8, i: u16, s: u8| OverrideView {
            target: format!("{}:{i}", ["venue", "feature", "relayer"][kind as usize]),
            state: OVR_NAMES[s as usize & 3].to_string(),
            bound_seq: e.po.bound.iter().find(|b| b.kind == kind && b.index == i).map(|b| U64(b.seq)),
        };
        for i in 0..VENUE_SLOTS {
            if e.po.venue(i) != OVR_PLATFORM {
                overrides.push(ovr(BOUND_VENUE, i as u16, e.po.venue(i)));
            }
        }
        for b in 0..32u8 {
            if e.po.feature(b) != OVR_PLATFORM {
                overrides.push(ovr(BOUND_FEATURE, b as u16, e.po.feature(b)));
            }
        }
        for s in 0..KEY_SLOTS {
            if e.po.relayer(s) != OVR_PLATFORM {
                overrides.push(ovr(BOUND_RELAYER, s as u16, e.po.relayer(s)));
            }
        }
        let restrictions = RestrictionsView {
            venues_off,
            features_off: (0..FEATURES.len() as u8)
                .filter(|b| px.feature_off(*b))
                .map(|b| FEATURES[b as usize].to_string())
                .collect(),
            keys_refused: (0..KEY_SLOTS).filter(|s| px.key_refused(*s)).map(|s| s as u16).collect(),
            limits: (0..N_LIMITS)
                .filter(|i| px.limits[*i] != NO_LIMIT)
                .map(|i| format!("{}:{}", LIMITS[i].name, px.limits[i]))
                .collect(),
            venue_patches: px.patches.iter().filter(|p| p.venue != NO_PATCH).count() as u8,
            programs_removed: px.n_programs,
            taxed_added: px
                .taxed_list()
                .iter()
                .map(|(s, k, g)| format!("{s}:{}:{g}", tax_kind_name(*k)))
                .collect(),
            fee_keys_removed: px.n_fee_keys,
            cosign_keys_removed: (0..64u8).filter(|i| px.cosign_keys_off & (1 << i) != 0).collect(),
            cosign_k_min: px.cosign_k_min,
            cosign_max_age: (px.cosign_max_age != u32::MAX).then_some(px.cosign_max_age),
        };
        PlatformStateView {
            seq: U64(r.ps.unwrap_or(0)),
            applied_seq: U64(e.pc.seq),
            allocated: e.allocated,
            platform_paid: U128(px.platform_paid),
            follow: e.po.follow,
            cosign: e.cosign_on(&f),
            pending: r
                .pq
                .items
                .iter()
                .map(|p| PendingItemView { item: item_name(&p.key), eta_ns: U64(p.eta) })
                .collect(),
            vetoes: r.pv.items.iter().map(item_name).collect(),
            overrides,
            restrictions,
            consents: r
                .oa
                .items
                .iter()
                .map(|c| ConsentView {
                    section: PAGES.get(c.section as usize).copied().unwrap_or("?").to_string(),
                    hash: near_sdk::bs58::encode(c.hash).into_string(),
                    explicit: c.explicit,
                    clear_oneclick: c.clear_oneclick,
                })
                .collect(),
            fee_bps: e.fee_bps(env::block_timestamp()),
            fee_records: e.po.fee.live.iter().filter(|(_, u)| *u > env::block_timestamp()).count() as u8,
            features_on: (0..FEATURES.len() as u8)
                .filter(|b| e.feature_on(*b, &f))
                .map(|b| FEATURES[b as usize].to_string())
                .collect(),
            oneclick: e.oneclick(),
            oneclick_tombstones: e.pc.oneclick.tombstones.iter().map(|b| b.count_ones() as u16).sum(),
            home: e.pc.home.list(),
            venue_gen: e.pc.venue_gen,
            relayer_gen: e.pc.relayer_gen,
            pages: PAGES
                .iter()
                .zip(e.pc.read)
                .map(|(n, s)| PageReadView { name: n.to_string(), read: U64(s) })
                .collect(),
        }
    }

    /// Plan §3.4: the applied venue table (base with patches + overlay entries - disabled). Not the
    /// dispatch truth: the flags a dispatch checks are `get_effective_venues`'s (5d review nit 2).
    /// 5e: an entry is `dispatchable` when it is a row of the dispatch table (every base entry, and
    /// an overlay entry this code plans: `dispatch::overlay_plannable`, overlapping no other row).
    pub fn get_venues(&self) -> Vec<VenueView> {
        let f = self.facts();
        let e = Effective::new(&load(), f.creation_fee);
        // WP5b (Q-H): as the dispatch resolves it (a venue two overlay rows claim is no row)
        let d = self.dispatch(env::block_timestamp());
        e.venues(&f)
            .into_iter()
            .filter_map(|(id, i, spec)| {
                let dispatchable = i < BASE_SLOTS || d.kept(&id).is_some();
                Some(VenueView { id: id.parse().ok()?, index: i as u16, spec, dispatchable })
            })
            .collect()
    }

    /// 5d, requirement A: the venue table every dispatch-time check reads, one row per base entry
    /// and (5e) per dispatchable overlay entry (switched-off ones included), with the four flags as
    /// the fire path reads them. A relayer fire through a venue needs its row `enabled` and
    /// `relayer`; a Chain or continuation leg also `chain_leg`; a new order `orderable`.
    ///
    /// The row is the venue part of the fire predicate, not all of it (5d review nit 3). Also
    /// checked at dispatch, outside the view: the compiled family rules (meme.cooking is never an
    /// order venue; a Kelytra round trip and a Nearrr tax-view buy are never Chain legs,
    /// E_CHAIN_LEG); a Plach msg's programs (a removed one is E_PROGRAM_OFF; the view has no
    /// `programs` field); the op's gas against MIN_SWAP_GAS (20 TGas) and a Shards sell's compiled
    /// 100 TGas cap below the row's `max_gas_tgas`; the order's own `dexes`; the relayer key
    /// (E_KEY_REFUSED); the feature bits (CHAIN_ORDERS, RELAYER_BUYS, INTENTS_ROUTES); and the tax
    /// gate (a taxed output; E_TAX_AMBIGUOUS).
    pub fn get_effective_venues(&self) -> Vec<EffectiveVenueView> {
        let d = self.dispatch(env::block_timestamp());
        d.enumerate()
            .iter()
            .filter_map(|r| {
                let [enabled, orderable, chain_leg, relayer] = row_flags(&r.spec);
                Some(EffectiveVenueView {
                    id: r.id.parse().ok()?,
                    index: r.index as u16,
                    family: r.spec.family,
                    matches: if r.by_label() { "label" } else { "exact" }.to_string(),
                    enabled,
                    orderable,
                    chain_leg,
                    relayer,
                    max_gas_tgas: r.spec.max_gas_tgas,
                    leg2_min_gas_tgas: r.spec.leg2_min_gas_tgas,
                    removed: r.overlay() && r.gone,
                })
            })
            .collect()
    }

    /// Plan §3.5: the 15 limits, effective (applied, lowered by the overlay), with their bounds. v1.7 (WP6, T15
    /// removed): slot 1 is listed as `retired_max_order_ttl_days` (0, binds nothing), and (queue-contract Q9) slot 9
    /// as `retired_max_gas_fund`, so every index stays.
    pub fn get_limits(&self) -> Vec<LimitView> {
        let f = self.facts();
        let e = Effective::new(&try_load_light().unwrap_or_else(|_| fail("E_STATE")), f.creation_fee);
        LIMITS
            .iter()
            .enumerate()
            .map(|(i, l)| LimitView {
                name: l.name.to_string(),
                value: U128(e.limit(i, &f)),
                default: U128(l.default),
                floor: U128(l.floor),
                ceiling: U128(l.ceiling),
                live: l.live,
                restricted: e.px.limits[i] != NO_LIMIT,
            })
            .collect()
    }
}

/// C70-50 (Phase 4, UNR-E-17): paged cleanup of all platform records (`pc`, `pq`, `pv`, `po`, `oa`,
/// `ps`, `rl`, `vl`, `vt`, `vs`, `vk`, `vi`, `vg`, `vr`, `vp`) EXCEPT `K_PX` (`px` is removed only
/// in Phase 5). Uses `cursor` across receipts (0 = base/sections/relayer/allowlist; 1 + g = gen `g`
/// scanning `0..=max(cur_gen, vt_from)`), returning `true` when complete.
pub(crate) fn clear_for_close_page(allowlist_ids: &[String], cursor: &mut u64, gas_keep: u64) -> bool {
    let gas_left = || env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
    let remove_row = |id: &str| {
        env::storage_remove(&rkey(Rk::Row(id)));
        env::storage_remove(&rkey(Rk::Flag(id)));
        if let Some(parent) = dispatch::label_parent(id) {
            env::storage_remove(&rkey(Rk::Flag(parent)));
        }
    };
    let (cur_gen, pc_venue_ids) = match read_pc() {
        Ok(Some(pc)) => {
            let v: Vec<String> =
                pc.atoms.iter().filter(|(k, _)| k.section == S_VENUES).map(|(k, _)| k.key.clone()).collect();
            (pc.venue_gen, v)
        }
        _ => (0, vec![]),
    };
    let vt_from = read::<Vt>(K_VT).ok().flatten().map(|t| t.from);
    let max_gen = cur_gen.max(vt_from.unwrap_or(0));

    let mut removed_rows: usize = 0;
    if *cursor == 0 {
        if let Ok(rows) = read_index(BASE_IDX, 0) {
            for id in rows {
                remove_row(&id);
                removed_rows += 1;
            }
        }
        env::storage_remove(&rkey(Rk::Index(BASE_IDX, 0)));
        for id in allowlist_ids {
            remove_row(id);
            removed_rows += 1;
        }
        for id in &pc_venue_ids {
            remove_row(id);
            removed_rows += 1;
        }
        for s in PAGED_SECTIONS {
            env::storage_remove(&rkey(Rk::Section(s)));
        }
        for p in 0..N_RELAYER_PAGES as u8 {
            env::storage_remove(&rkey(Rk::Relayer(p)));
        }
        *cursor = 1;
        if removed_rows >= 128 || gas_left() < gas_keep {
            return false;
        }
    }

    while *cursor - 1 <= u64::from(max_gen) {
        if removed_rows >= 128 || gas_left() < gas_keep {
            return false;
        }
        let g = (*cursor - 1) as u32;
        for i in 0..N_OVERLAY_PAGES as u8 {
            if let Ok(rows) = read_index(i, g) {
                for id in rows {
                    remove_row(&id);
                    removed_rows += 1;
                }
            }
            env::storage_remove(&rkey(Rk::Index(i, g)));
        }
        let gk = rkey(Rk::Gone(g));
        if let Some(b) = env::storage_read(&gk) {
            if let Ok(gone) = near_sdk::borsh::from_slice::<GoneIds>(&b) {
                for id in gone.ids {
                    remove_row(&id);
                    removed_rows += 1;
                }
            }
            env::storage_remove(&gk);
        }
        *cursor += 1;
    }

    env::storage_remove(&rkey(Rk::Plach));
    env::storage_remove(&rkey(Rk::Vt));
    for k in [K_PC, K_PQ, K_PV, K_PO, K_OA, K_PS, roles::K_RL] {
        env::storage_remove(k);
    }
    true
}
