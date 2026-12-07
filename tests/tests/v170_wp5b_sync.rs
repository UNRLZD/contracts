//! TA 1.7.0 WP5b task W2 in the sandbox (card queue-contract; docs/contracts/ta-170-wp5b-layout.md §4, §8 rows
//! "sync O(page)" and "no `size` refusal"; CTO rulings §9 Q-G): the config sync at O(page), on the real wasm and the
//! real factory. The Q4 ceiling is built the way G7 builds it (v170_frozen.rs `g7`, copied, not shared: that file is
//! frozen): 3-letter dispatchable entries listed a page a sync through `set_platform_config` + `sync_platform_config`,
//! turned into recovery rows by a generation bump (all 8 pages, empty, read whole), generation after generation, here
//! for the ruling's 6 generations (1,344 recovery rows), then a 7th listed whole.
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId};
use serde_json::{json, Value};

/// The Q4 ceiling's older generations (§1: 1,344 recovery rows over 6 gens).
const GENS: u32 = 6;
/// What a sync attaches (G7's unit).
const SYNC_TGAS: u64 = 300;

/// The admin's `set_platform_config` of `pages` on the real factory (as `g7_set`).
async fn set(env: &Env, pages: serde_json::Map<String, Value>) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .admin
        .call(env.factory.id(), "set_platform_config")
        .args_json(json!({ "pages": pages }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

/// One sync's outcome: `on_platform_pages`' burn and attached gas (TGas), whether it applied (a `config_synced` and
/// no failed receipt of the account), the items it refused `size`, and how many entries it applied.
struct Synced {
    burnt: f64,
    attached: f64,
    synced: bool,
    sized: usize,
    applied: usize,
    /// the event's `venues_off` / `venues_on` (rows the sync loaded, by id) and `venues_gate_idx` (CTO rulings 24 Nov
    /// 15:42Z, 19:00Z: venues on unread pages, by table index, each moved flag with its new gate)
    off: Vec<String>,
    on: Vec<String>,
    gate_idx: Vec<String>,
    /// the event's `refused` items as `<item>:<reason>`
    refused: Vec<String>,
}

/// A sync of `names` by `stranger` (2 N deposit, SYNC_TGAS), as `g7_sync`.
async fn sync(env: &Env, stranger: &Account, ta: &AccountId, names: &[String]) -> anyhow::Result<Synced> {
    sync_at(env, stranger, ta, names, SYNC_TGAS).await
}

/// `sync` attaching `tgas`.
async fn sync_at(
    env: &Env,
    stranger: &Account,
    ta: &AccountId,
    names: &[String],
    tgas: u64,
) -> anyhow::Result<Synced> {
    let r = stranger
        .call(ta, "sync_platform_config")
        .args_json(json!({ "pages": names }))
        .deposit(NearToken::from_near(2))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?;
    let (mut burnt, mut attached) = (0.0, 0.0);
    for (to, m, att, b) in pages::receipt_gas(env, &r, stranger.id()).await? {
        if to == ta.as_str() && m == "on_platform_pages" {
            (burnt, attached) = (b, att);
        }
    }
    let data: Option<Value> = r
        .logs()
        .iter()
        .find(|l| l.contains("\"config_synced\""))
        .and_then(|l| serde_json::from_str::<Value>(l.trim_start_matches("EVENT_JSON:")).ok())
        .map(|v| v["data"].clone());
    let synced = data.is_some() && !r.receipt_failures().iter().any(|f| f.executor_id == *ta);
    if !synced {
        println!("W2 sync of {names:?} not applied: {:?} {:?}", r.logs(), r.receipt_failures());
    }
    let d = data.unwrap_or_default();
    let sized = d["refused"].as_array().map_or(0, |a| a.iter().filter(|x| x["reason"] == "size").count());
    // past 8 KiB the event's lists are their counts
    let applied = d["applied"].as_array().map_or(d["applied"].as_u64().unwrap_or(0) as usize, |a| a.len());
    let strs = |k: &str| -> Vec<String> {
        d[k].as_array().map_or(vec![], |a| a.iter().filter_map(|e| e.as_str().map(String::from)).collect())
    };
    let (off, on, gate_idx) = (strs("venues_off"), strs("venues_on"), strs("venues_gate_idx"));
    let refused = d["refused"].as_array().map_or(vec![], |a| {
        a.iter()
            .map(|x| format!("{}:{}", x["item"].as_str().unwrap_or(""), x["reason"].as_str().unwrap_or("")))
            .collect()
    });
    Ok(Synced { burnt, attached, synced, sized, applied, off, on, gate_idx, refused })
}

/// G7's 3-letter ids (`sid`).
fn sid(n: u64) -> String {
    [n / 676, n / 26 % 26, n % 26].iter().map(|d| (b'a' + *d as u8) as char).collect()
}

fn page(k: u64) -> String {
    format!("venues:{k}")
}

/// Overlay page `k` at generation `gen`: entries `n + 28k ..` (G7's dispatchable RheaDcl entries).
fn listed(gen: u32, k: u64, n: u64) -> serde_json::Map<String, Value> {
    let es: Vec<Value> = (28 * k..28 * k + 28)
        .map(|i| json!({"id": sid(n + i), "idx": i, "family": "RheaDcl", "orderable": true}))
        .collect();
    let mut p = serde_json::Map::new();
    p.insert(page(k), json!(json!({"gen": gen, "entries": es}).to_string()));
    p
}

/// The account's table from its own view: overlay entries live, recovery rows.
/// The overlay entries live, from the account's own view. (The view lists this generation only: an older generation's
/// recovery row is read by its id, WP5b §3; and the sandbox refuses a state view of an account this size, so the
/// recovery rows are counted from the bumps' own `config_synced`: each entry a bump turns into one is `applied`.)
async fn table(env: &Env, ta: &AccountId) -> anyhow::Result<usize> {
    let ev: Vec<Value> = env.worker.view(ta, "get_effective_venues").await?.json()?;
    let live =
        ev.iter().filter(|v| v["removed"] == false && v["index"].as_u64().is_some_and(|i| i >= 32)).count();
    Ok(live)
}

/// §8 "sync O(page)" and "no `size` refusal" on chain. The Q4 ceiling through real syncs: 6 generations of 224
/// entries (each page synced alone, then the generation bumped, read whole: 1,344 recovery rows), a 7th generation
/// listed on pages 1..7 (196 rows), then its page 0 (28 new entries) synced alone. That sync and the account's first
/// (page 0 of generation 1, on a fresh account: the same 28-entry page) each burn at most half the gas their callback
/// gets from a 300 TGas sync. Every sync applies its page whole and none refuses `size`, though the rows the account
/// stores are past the 32 KiB that 9ee00e96f's `MAX_PC_BYTES` held. Before (9ee00e96f, §1): one page burnt 10.3 TGas
/// at generation 1, page 0, rising to 256.1 at generation 6, page 7 (a miss from generation 3), and the account
/// refused widenings `size` once `pc` reached 32 KiB.
#[tokio::test]
async fn wp5b_sync_is_o_page_at_the_q4_ceiling_on_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("w2", 40 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let st: Value = env.worker.view(&u.account, "get_platform_state").await?.json()?;
    assert_eq!(st["allocated"], true, "allocated at create");
    let stranger = sub(&env.root, "w2-s", 1_000 * NEAR).await?;
    let ta = u.account.clone();
    let all: Vec<String> = (0..8).map(page).collect();
    let mut misses: Vec<String> = vec![];
    let check = |what: String, s: &Synced, want: usize, misses: &mut Vec<String>| {
        println!(
            "W2 {what}: on_platform_pages burnt {:.3} of {:.3} TGas attached (half {:.3}); applied {} refused size {}",
            s.burnt,
            s.attached,
            s.attached / 2.0,
            s.applied,
            s.sized
        );
        if !s.synced || s.sized > 0 || s.applied != want {
            misses.push(format!(
                "{what}: synced {} size {} applied {} of {want}",
                s.synced, s.sized, s.applied
            ));
        }
    };
    let mut fresh = None;
    let mut gone = 0;
    for gen in 1..=GENS {
        let n = 224 * (gen as u64 - 1);
        for k in 0..8u64 {
            ok(set(&env, listed(gen, k, n)).await?)?;
            let s = sync(&env, &stranger, &ta, &[page(k)]).await?;
            check(format!("gen {gen} venues:{k}"), &s, 28, &mut misses);
            fresh.get_or_insert((s.burnt, s.attached));
        }
        // every entry of this generation becomes a recovery row: the next one, all 8 pages empty, read whole
        let bump: serde_json::Map<String, Value> =
            (0..8).map(|k| (page(k), json!(json!({"gen": gen + 1, "entries": []}).to_string()))).collect();
        ok(set(&env, bump).await?)?;
        let s = sync(&env, &stranger, &ta, &all).await?;
        // (each entry it turns into a recovery row is `applied`: 224, counted toward the 1,344)
        check(format!("gen bump to {}", gen + 1), &s, 224, &mut misses);
        gone += s.applied;
        let live = table(&env, &ta).await?;
        println!("W2 after gen {gen}: {live} overlay entries live, {gone} recovery rows");
    }
    // generation 7: pages 1..7 listed (196 rows), then page 0 alone, the measured sync
    let gen = GENS + 1;
    let n = 224 * GENS as u64;
    for k in 1..8u64 {
        ok(set(&env, listed(gen, k, n)).await?)?;
        let s = sync(&env, &stranger, &ta, &[page(k)]).await?;
        check(format!("gen {gen} venues:{k}"), &s, 28, &mut misses);
    }
    ok(set(&env, listed(gen, 0, n)).await?)?;
    let ceiling = sync(&env, &stranger, &ta, &[page(0)]).await?;
    check(format!("Q4 ceiling gen {gen} venues:0"), &ceiling, 28, &mut misses);
    let live = table(&env, &ta).await?;
    // what 9ee00e96f's `pc` would weigh with this table (G7's figures, v170_frozen.rs `G7Shape::Ceiling`: 644 B fixed,
    // 48 B an entry, 18 B its recovery row), against its 32 KiB MAX_PC_BYTES
    let old_pc = 644 + 48 * live + 18 * gone;
    let (fresh, fresh_att) = fresh.unwrap();
    println!(
        "W2 sync O(page): one overlay page burns {fresh:.3} TGas fresh (half its callback {:.3}) and {:.3} at the Q4 \
         ceiling (half {:.3}), {:+.1} %; {live} entries live, {gone} recovery rows ({old_pc} B of 9ee00e96f's pc)",
        fresh_att / 2.0,
        ceiling.burnt,
        ceiling.attached / 2.0,
        (ceiling.burnt - fresh) / fresh * 100.0,
    );
    assert_eq!(gone, 224 * GENS as usize, "every older generation's entry kept as a recovery row");
    assert_eq!(live, 224, "the 7th generation listed whole");
    assert!(old_pc > 32 * 1_024, "the table is past 9ee00e96f's 32 KiB account bound: {old_pc} B");
    assert!(fresh <= fresh_att / 2.0, "fresh: {fresh:.3} TGas > half of {fresh_att:.3}");
    assert!(
        ceiling.burnt <= ceiling.attached / 2.0,
        "ceiling: {:.3} TGas > half of {:.3}",
        ceiling.burnt,
        ceiling.attached
    );

    // §4 addition (switch_pages / with_pages): a `pages: []` sync whose restriction switches one venue on each of
    // the 8 pages it doesn't read (224 live rows), then the sync after its lift: each reads those 8 pages whole
    // for `venues_switched` (the 8-page worst of the addition), each held to half its callback
    let items: Vec<Value> =
        (0..8u64).map(|k| json!({"venues": {"id": sid(n + 28 * k), "enabled": false}})).collect();
    let r = env
        .admin
        .call(env.factory.id(), "restrict_platform")
        .args_json(json!({ "items": items }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?;
    let at: Value = serde_json::from_str(
        r.logs()
            .iter()
            .find(|l| l.contains("platform_restricted"))
            .unwrap()
            .trim_start_matches("EVENT_JSON:"),
    )?;
    ok(r)?;
    let mut halves = vec![];
    // the event names each of the 8: by id when the sync loaded its row (a restriction names its venue, so the sync
    // reads that row), else by its table index (32 + 28k: the base's 32 slots first), with no row read for it
    // (gate 0 for the restriction, 1 for its lift: CTO 24 Nov 19:00Z)
    let named = |by_id: &[String], by_idx: &[String], gate: u8, what: &str, misses: &mut Vec<String>| {
        println!("W2 {what}: event names by id {by_id:?}, by index {by_idx:?}");
        for k in 0..8u64 {
            let (id, i) = (format!("{}:enabled", sid(n + 28 * k)), (32 + 28 * k).to_string());
            let at = |e: &String| {
                e.split_once(':')
                    .is_some_and(|(x, f)| x == i && f.split('+').any(|g| g == format!("enabled={gate}")))
            };
            if !by_id.contains(&id) && !by_idx.iter().any(at) {
                misses.push(format!("{what}: neither {id} nor {i} in the event"));
            }
        }
    };
    let s = sync(&env, &stranger, &ta, &[]).await?;
    check("restriction on 8 unread pages (pages: [])".into(), &s, s.applied, &mut misses);
    let enabled = |ev: &[Value], id: &str| ev.iter().find(|v| v["id"] == id).map(|v| v["enabled"] == true);
    let ev: Vec<Value> = env.worker.view(&ta, "get_effective_venues").await?.json()?;
    for k in 0..8u64 {
        if enabled(&ev, &sid(n + 28 * k)) != Some(false) {
            misses.push(format!("restriction: {} on page {k} not switched off", sid(n + 28 * k)));
        }
    }
    named(&s.off, &s.gate_idx, 0, "restriction", &mut misses);
    halves.push(("restriction on 8 unread pages", s.burnt, s.attached));
    ok(env
        .admin
        .call(env.factory.id(), "lift_restriction")
        .args_json(json!({ "seq": at["data"]["seq"] }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let s = sync(&env, &stranger, &ta, &[]).await?;
    check("lift on 8 unread pages (pages: [])".into(), &s, s.applied, &mut misses);
    let ev: Vec<Value> = env.worker.view(&ta, "get_effective_venues").await?.json()?;
    for k in 0..8u64 {
        if enabled(&ev, &sid(n + 28 * k)) != Some(true) {
            misses.push(format!("lift: {} on page {k} not switched back on", sid(n + 28 * k)));
        }
    }
    named(&s.on, &s.gate_idx, 1, "lift", &mut misses);
    halves.push(("lift on 8 unread pages", s.burnt, s.attached));

    // the same 8-page switch with R full (the 8 venue-offs, then feature switch-offs, the most items per byte, until
    // the factory refuses E_RESTRICT_SIZE), on `pages: []` at the brake's attach, MIN_SYNC_GAS 150: it lands and its
    // callback burns at most half its gas; then the lift of the 8, at 150 as well
    let mut fill: Vec<Value> =
        (0..8u64).map(|k| json!({"venues": {"id": sid(n + 28 * k), "enabled": false}})).collect();
    fill.extend((0..256u32).map(|i| json!({"features": {"bit": i, "on": false}})));
    let mut added = 0;
    let mut venue_seq = None;
    for c in fill.chunks(8) {
        let r = env
            .admin
            .call(env.factory.id(), "restrict_platform")
            .args_json(json!({ "items": c }))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?;
        if !r.is_success() {
            assert!(format!("{:?}", r.failures()).contains("E_RESTRICT_SIZE"), "{:?}", r.failures());
            break;
        }
        if venue_seq.is_none() {
            let l = r.logs().iter().find(|l| l.contains("platform_restricted")).unwrap().to_string();
            venue_seq = Some(
                serde_json::from_str::<Value>(l.trim_start_matches("EVENT_JSON:"))?["data"]["seq"].clone(),
            );
        }
        added += c.len();
    }
    let s = sync_at(&env, &stranger, &ta, &[], 150).await?;
    check(
        format!("R full ({added} restrictions), 8 unread pages switched, pages: [] at 150"),
        &s,
        s.applied,
        &mut misses,
    );
    named(&s.off, &s.gate_idx, 0, "R full", &mut misses);
    halves.push(("R full, 8 unread pages switched, at 150", s.burnt, s.attached));
    ok(env
        .admin
        .call(env.factory.id(), "lift_restriction")
        .args_json(json!({ "seq": venue_seq.unwrap() }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let s = sync_at(&env, &stranger, &ta, &[], 150).await?;
    check("R nearly full, the 8 lifted, pages: [] at 150".into(), &s, s.applied, &mut misses);
    named(&s.on, &s.gate_idx, 1, "R nearly full lift", &mut misses);
    halves.push(("R nearly full, the 8 lifted, at 150", s.burnt, s.attached));

    // the relayer pages, loaded whole by every sync: full (223 additions at slots 32..254, generation 1), then a
    // `pages: []` sync and a one-overlay-page sync beside them
    let key = |i: u64| {
        let mut b = [0x5au8; 32];
        b[..8].copy_from_slice(&i.to_le_bytes());
        format!("ed25519:{}", bs58::encode(b).into_string())
    };
    let mut rp = serde_json::Map::new();
    for k in 0..4u64 {
        let keys: Vec<Value> =
            (32 + 56 * k..(32 + 56 * (k + 1)).min(255)).map(|i| json!({"idx": i, "key": key(i)})).collect();
        rp.insert(format!("relayer:{k}"), json!(json!({"gen": 1, "keys": keys}).to_string()));
    }
    ok(set(&env, rp).await?)?;
    let names: Vec<String> = (0..4).map(|k| format!("relayer:{k}")).collect();
    let s = sync(&env, &stranger, &ta, &names).await?;
    check("relayer pages filled (4 pages, 223 keys)".into(), &s, 223, &mut misses);
    let s = sync(&env, &stranger, &ta, &[]).await?;
    check("pages: [] at full relayer pages".into(), &s, 0, &mut misses);
    halves.push(("pages: [] at full relayer pages", s.burnt, s.attached));
    let s = sync(&env, &stranger, &ta, &[page(3)]).await?;
    check("venues:3 re-read at full relayer pages".into(), &s, 0, &mut misses);
    halves.push(("one overlay page at full relayer pages", s.burnt, s.attached));
    for (what, b, att) in halves {
        println!("W2 {what}: {b:.3} TGas of half {:.3}", att / 2.0);
        if b > att / 2.0 {
            misses.push(format!("{what}: {b:.3} > half of {att:.3}"));
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
    Ok(())
}

/// W2c (CTO 24 Nov 20:27Z, 21:14Z; ta-170-wp5b-layout.md §12): the overlay generation bump, landed a page a sync. Each
/// landing sync (the first starts the transition, the 8th completes it) burns at most half the gas its callback
/// (`on_platform_pages`) gets from a 300 TGas sync. `rows` is the recovery rows the account holds before the bump.
/// Before (5dc2858ee): a page of the new generation read alone was refused `gen_partial`, so the bump was one read of
/// all 8 pages (141.276 to 142.302 TGas at the Q4 ceiling, 254.161 at Typical, every one over half).
struct Bump {
    rows: usize,
    gen: u32,
    landings: Vec<Synced>,
}

fn bump_table(what: &str, bumps: &[Bump]) -> Vec<String> {
    println!("W2c bump at {what}: rows | gen | page | burnt | budget | half | applied | refused");
    let mut misses = vec![];
    for b in bumps.iter() {
        for (k, w) in b.landings.iter().enumerate() {
            println!(
                "W2c | {} | {}->{} | venues:{k} | {:.3} | {:.3} | {:.3} | {} | {:?}",
                b.rows,
                b.gen - 1,
                b.gen,
                w.burnt,
                w.attached,
                w.attached / 2.0,
                w.applied,
                w.refused
            );
            if !w.synced || !w.refused.is_empty() || w.burnt > w.attached / 2.0 {
                misses.push(format!(
                    "{what} bump to gen {} at {} rows, venues:{k}: synced {} refused {:?} burnt {:.3} of {:.3} (at most half)",
                    b.gen, b.rows, w.synced, w.refused, w.burnt, w.attached
                ));
            }
        }
    }
    misses
}

/// The 8 landings of a bump, a page a sync.
async fn land_pages(env: &Env, stranger: &Account, ta: &AccountId) -> anyhow::Result<Vec<Synced>> {
    let mut out = vec![];
    for k in 0..8u64 {
        out.push(sync(env, stranger, ta, &[page(k)]).await?);
    }
    Ok(out)
}

/// The bump at the Q4 ceiling shape (G7's 3-letter RheaDcl entries, 224 a generation, each page synced alone): the
/// bump to generation g + 1 (all 8 pages empty, every entry of g becomes a recovery row) at 0, 224, ..., 1,344
/// recovery rows (g = 1..7). Before (W2b at 731db4fce, 0..1,120 rows): 141.341 to 142.368 of 253.276 TGas, every bump
/// over half.
#[tokio::test]
async fn wp5b_gen_bump_is_at_most_half_its_budget_at_the_q4_ceiling_on_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("w2c", 40 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let stranger = sub(&env.root, "w2c-s", 1_000 * NEAR).await?;
    let ta = u.account.clone();
    let mut bumps = vec![];
    let mut misses = vec![];
    for gen in 1..=GENS + 1 {
        let n = 224 * (gen as u64 - 1);
        for k in 0..8u64 {
            ok(set(&env, listed(gen, k, n)).await?)?;
            let s = sync(&env, &stranger, &ta, &[page(k)]).await?;
            if !s.synced || s.applied != 28 {
                misses.push(format!("gen {gen} venues:{k}: synced {} applied {}", s.synced, s.applied));
            }
        }
        let bump: serde_json::Map<String, Value> =
            (0..8).map(|k| (page(k), json!(json!({"gen": gen + 1, "entries": []}).to_string()))).collect();
        ok(set(&env, bump).await?)?;
        let landings = land_pages(&env, &stranger, &ta).await?;
        bumps.push(Bump { rows: n as usize, gen: gen + 1, landings });
    }
    misses.extend(bump_table("the Q4 ceiling", &bumps));
    assert!(misses.is_empty(), "{misses:#?}");
    Ok(())
}

/// The bump at G7's Typical shape (g7_common `Shape::Typical`, built the same way here: 50 recovery rows of
/// generation 1, then 224 entries at generation 2 with 64-char ids and a token rule, about 138 B a row, each page
/// synced alone), then generation 3 relisting the same 224 entries in reverse (entry i at index 223 - i, so every id
/// changes page): the bump the transition is for, at 50 recovery rows.
#[tokio::test]
async fn wp5b_gen_bump_is_at_most_half_its_budget_at_the_typical_shape_on_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("w2ct", 40 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let stranger = sub(&env.root, "w2ct-s", 100 * NEAR).await?;
    let ta = u.account.clone();
    let all: Vec<String> = (0..8).map(page).collect();
    let mut misses = vec![];
    // 50 recovery rows: listed and delisted at generation 1, then the bump to 2 (every page empty, read whole)
    let gone = |on: bool| -> serde_json::Map<String, Value> {
        (0..2u64)
            .map(|k| {
                let es: Vec<Value> = (28 * k..(28 * k + 28).min(50))
                    .filter(|_| on)
                    .map(|i| json!({"id": format!("r{i:03}.near"), "idx": i, "family": "RheaDcl"}))
                    .collect();
                (page(k), json!(json!({"gen": 1, "entries": es}).to_string()))
            })
            .collect()
    };
    let two: Vec<String> = vec![page(0), page(1)];
    for on in [true, false] {
        ok(set(&env, gone(on)).await?)?;
        let s = sync(&env, &stranger, &ta, &two).await?;
        misses.extend((!s.synced).then(|| format!("recovery rows listed {on}: not synced")));
    }
    let empty = |gen: u32| -> serde_json::Map<String, Value> {
        (0..8).map(|k| (page(k), json!(json!({"gen": gen, "entries": []}).to_string()))).collect()
    };
    ok(set(&env, empty(2)).await?)?;
    misses.extend(
        (!sync(&env, &stranger, &ta, &all).await?.synced).then(|| "bump to 2: not synced".to_string()),
    );
    let entry = |i: u64, at: u64, l: usize| {
        json!({"id": format!("{}{i:03}.near", "v".repeat(56)), "idx": at, "family": "RheaDcl", "orderable": true,
        "token_rule": {"under": [format!("{}.near", "t".repeat(l - 5))], "exact": []}})
    };
    // a 17-char rule id puts 224 atoms at 30,912 B (factory `venue_items`), within its E_PC_SIZE
    let mut rule = [17usize; 8];
    for k in 0..8u64 {
        loop {
            let es: Vec<Value> = (28 * k..28 * k + 28).map(|i| entry(i, i, rule[k as usize])).collect();
            let mut p = serde_json::Map::new();
            p.insert(page(k), json!(json!({"gen": 2, "entries": es}).to_string()));
            let r = set(&env, p).await?;
            if r.is_success() {
                break;
            }
            let e = format!("{:?}", r.failures());
            assert!(e.contains("E_PC_SIZE") && rule[k as usize] > 6, "venues:{k}: {e}");
            rule[k as usize] -= 1;
        }
        let s = sync(&env, &stranger, &ta, &[page(k)]).await?;
        misses.extend(
            (!s.synced || s.applied != 28).then(|| format!("gen 2 venues:{k}: applied {}", s.applied)),
        );
    }
    // a Typical entry carries a token rule, so no dispatch plans it (`overlay_plannable`): counted from `get_venues`
    let typical = |env: &Env, ta: &AccountId| {
        let (w, ta) = (env.worker.clone(), ta.clone());
        async move {
            let v: Vec<Value> = w.view(&ta, "get_venues").await?.json()?;
            anyhow::Ok(v.iter().filter(|v| v["id"].as_str().is_some_and(|id| id.starts_with("vvvv"))).count())
        }
    };
    let live = typical(&env, &ta).await?;
    assert_eq!(live, 224, "the Typical shape: 224 entries live");
    // generation 3: the same 224, reversed (every id on another page), all 8 pages in one set
    let three: serde_json::Map<String, Value> = (0..8u64)
        .map(|k| {
            let es: Vec<Value> =
                (28 * k..28 * k + 28).map(|at| entry(223 - at, at, rule[(7 - k) as usize])).collect();
            (page(k), json!(json!({"gen": 3, "entries": es}).to_string()))
        })
        .collect();
    ok(set(&env, three).await?)?;
    let landings = land_pages(&env, &stranger, &ta).await?;
    let live = typical(&env, &ta).await?;
    println!("W2c Typical after the bump to 3: {live} entries live");
    misses.extend(bump_table("the Typical shape", &[Bump { rows: 50, gen: 3, landings }]));
    assert_eq!(live, 224, "every entry relisted at generation 3 is live");
    assert!(misses.is_empty(), "{misses:#?}");
    Ok(())
}

/// §8 "sync O(page)" at G7's Typical shape (64-char ids and a token rule, about 138 B a row; v170_frozen.rs `g7`'s
/// `entry`, copied): the 8 pages published at generation 1, synced a page a sync; each sync, the last (page 0, with
/// the 7 others applied: 196 Typical rows) included, at most half the gas its callback gets from a 300 TGas sync, and
/// within 10 % of the first (page 1 on a fresh account).
#[tokio::test]
async fn wp5b_sync_of_a_typical_page_is_o_page_on_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("w2t", 40 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let stranger = sub(&env.root, "w2t-s", 100 * NEAR).await?;
    let ta = u.account.clone();
    let entry = |i: u64, l: usize| {
        json!({"id": format!("{}{i:03}.near", "v".repeat(56)), "idx": i, "family": "RheaDcl", "orderable": true,
        "token_rule": {"under": [format!("{}.near", "t".repeat(l - 5))], "exact": []}})
    };
    for k in 0..8u64 {
        // a 17-char rule id puts 224 atoms at 30,912 B (factory `venue_items`), within its E_PC_SIZE
        let mut l = 17;
        loop {
            let es: Vec<Value> = (28 * k..28 * k + 28).map(|i| entry(i, l)).collect();
            let mut p = serde_json::Map::new();
            p.insert(page(k), json!(json!({"gen": 1, "entries": es}).to_string()));
            let r = set(&env, p).await?;
            if r.is_success() {
                break;
            }
            let e = format!("{:?}", r.failures());
            assert!(e.contains("E_PC_SIZE") && l > 6, "venues:{k} rule id {l}: {e}");
            l -= 1;
        }
    }
    let mut misses = vec![];
    let mut first = None;
    for k in [1u64, 2, 3, 4, 5, 6, 7, 0] {
        let s = sync(&env, &stranger, &ta, &[page(k)]).await?;
        println!(
            "W2 Typical venues:{k}: on_platform_pages burnt {:.3} of {:.3} TGas attached (half {:.3}); applied {}",
            s.burnt,
            s.attached,
            s.attached / 2.0,
            s.applied
        );
        let f = *first.get_or_insert(s.burnt);
        if !s.synced
            || s.sized > 0
            || s.applied != 28
            || s.burnt > s.attached / 2.0
            || (s.burnt - f).abs() > f / 10.0
        {
            misses.push(format!(
                "venues:{k}: synced {} applied {} burnt {:.3} (first {f:.3})",
                s.synced, s.applied, s.burnt
            ));
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
    Ok(())
}

/// A relayer addition's key (secp256k1: the longest key form a page lists).
fn rkey_of(i: u32) -> String {
    let mut b = [0x3cu8; 64];
    b[..4].copy_from_slice(&i.to_le_bytes());
    format!("secp256k1:{}", bs58::encode(b).into_string())
}

/// The 4 relayer pages at generation `gen`, every addition slot (32..255) listed: key `i` at slot `slot(i)`.
fn relayer_pages(gen: u32, slot: impl Fn(u32) -> u32) -> serde_json::Map<String, Value> {
    let mut by_page: Vec<Vec<Value>> = vec![vec![]; 4];
    for i in 0..223u32 {
        let s = slot(i);
        by_page[((s - 32) / 56) as usize].push(json!({"idx": s, "key": rkey_of(i)}));
    }
    by_page
        .into_iter()
        .enumerate()
        .map(|(k, keys)| (format!("relayer:{k}"), json!(json!({"gen": gen, "keys": keys}).to_string())))
        .collect()
}

/// W2c point 5d (CTO 24 Nov 21:14Z): the relayer generation bump at its worst, the atomic rebase as built
/// (`machine::rebase_relayer`): 223 secp256k1 additions applied at generation 1 (every addition slot), then
/// generation 2 relisting all of them at other slots (key `i` from slot 32 + i to 254 - i), read whole. The bump's
/// sync burns at most half its callback's gas.
#[tokio::test]
async fn wp5b_relayer_gen_bump_at_its_worst_on_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("w2cr", 40 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let stranger = sub(&env.root, "w2cr-s", 100 * NEAR).await?;
    let ta = u.account.clone();
    let all: Vec<String> = (0..4).map(|k| format!("relayer:{k}")).collect();
    ok(set(&env, relayer_pages(1, |i| 32 + i)).await?)?;
    let s1 = sync(&env, &stranger, &ta, &all).await?;
    println!(
        "W2c relayer gen 1 (223 additions): synced {} burnt {:.3} applied {}",
        s1.synced, s1.burnt, s1.applied
    );
    ok(set(&env, relayer_pages(2, |i| 254 - i)).await?)?;
    let s2 = sync(&env, &stranger, &ta, &all).await?;
    let st: Value = env.worker.view(&ta, "get_platform_state").await?.json()?;
    println!(
        "W2c relayer bump 1->2 (223 additions moved): synced {} burnt {:.3} of {:.3} (half {:.3}); relayer_gen {}",
        s2.synced,
        s2.burnt,
        s2.attached,
        s2.attached / 2.0,
        st["relayer_gen"]
    );
    assert!(s1.synced && s1.applied == 223, "gen 1 applied {}", s1.applied);
    assert!(s2.synced && st["relayer_gen"] == 2, "the bump applied");
    assert!(s2.burnt <= s2.attached / 2.0, "relayer bump {:.3} > half of {:.3}", s2.burnt, s2.attached);
    Ok(())
}

/// Every overlay page at generation `gen`: `entries` by index (the factory puts each on its page), the rest empty.
fn gen_pages(gen: u32, entries: &[Value]) -> serde_json::Map<String, Value> {
    (0..8u64)
        .map(|k| {
            let es: Vec<&Value> =
                entries.iter().filter(|e| e["idx"].as_u64().is_some_and(|i| i / 28 == k)).collect();
            (page(k), json!(json!({"gen": gen, "entries": es}).to_string()))
        })
        .collect()
}

/// The account's own view of venue `id`: (index, enabled), when it is a live row of the table.
async fn venue(env: &Env, ta: &AccountId, id: &str) -> anyhow::Result<Option<(u64, bool)>> {
    let ev: Vec<Value> = env.worker.view(ta, "get_effective_venues").await?.json()?;
    Ok(ev
        .iter()
        .find(|v| v["id"] == id && v["removed"] == false)
        .map(|v| (v["index"].as_u64().unwrap_or(0), v["enabled"] == true)))
}

/// CTO ruling 24 Nov 21:14Z point 7 on the real factory and wasm: set b, land `venues:0`, set c, then list, delist and
/// patch on that account until it completes b and then c; with point 4's test inside it (a b-only venue restricted
/// mid-b goes off at the account's next sync). a (gen 1): a0 (page 0), a1 (page 1), kp (page 7). b (gen 2): kp moved
/// to page 0, nb (b only) beside it, a1 relisted not orderable (a patch), b7 on page 7, a0 dropped. c (gen 3):
/// kp and a1 at new indices, c5 listed, nb and b7 dropped. Every landing sync burns at most half its callback's gas.
/// Red at 8e2c2145a (= the 5dc2858ee wasm): `venues:0` of b read alone is `gen_partial`, and once c is set the factory
/// serves c's text only, so the account can never land b's other pages (rule 5: frozen for life).
#[tokio::test]
async fn w2c_set_b_land_one_page_set_c_then_complete_b_and_c_on_chain() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("w2cq", 40 * NEAR, (5 * NEAR, 60 * NEAR)).await?;
    let stranger = sub(&env.root, "w2cq-s", 100 * NEAR).await?;
    let ta = u.account.clone();
    let e = |id: &str, idx: u64| json!({"id": id, "idx": idx, "family": "RheaDcl", "orderable": true});
    let all: Vec<String> = (0..8).map(page).collect();
    let mut misses: Vec<String> = vec![];
    let mut halves: Vec<(String, f64, f64)> = vec![];
    // a, read whole
    ok(set(&env, gen_pages(1, &[e("aaa", 0), e("aab", 30), e("kpp", 200)])).await?)?;
    let s = sync(&env, &stranger, &ta, &all).await?;
    assert!(s.synced && s.applied == 3, "a: {:?}", s.refused);
    // set b; land its page 0 alone
    let mut a1 = e("aab", 31);
    a1["orderable"] = json!(false);
    ok(set(&env, gen_pages(2, &[e("kpp", 5), e("nbb", 6), a1, e("bbg", 201)])).await?)?;
    let s = sync(&env, &stranger, &ta, &[page(0)]).await?;
    println!("W2c b venues:0: synced {} burnt {:.3} refused {:?}", s.synced, s.burnt, s.refused);
    halves.push(("b venues:0 (starts the transition)".into(), s.burnt, s.attached));
    if !s.refused.is_empty() {
        misses.push(format!("b venues:0 refused {:?}", s.refused));
    }
    for (id, want) in [("kpp", Some((37, true))), ("nbb", Some((38, true))), ("aaa", Some((480, true)))] {
        let got = venue(&env, &ta, id).await?;
        if got != want {
            misses.push(format!("after b venues:0: {id} {got:?}, want {want:?}"));
        }
    }
    // set c; then point 4: a restriction on nbb (b only) reaches it at the next sync, mid-b
    ok(set(&env, gen_pages(3, &[e("kpp", 3), e("aab", 40), e("ccf", 150)])).await?)?;
    ok(env
        .admin
        .call(env.factory.id(), "restrict_platform")
        .args_json(json!({ "items": [{"venues": {"id": "nbb", "enabled": false}}] }))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let s = sync(&env, &stranger, &ta, &[]).await?;
    let st: Value = env.worker.view(&ta, "get_platform_state").await?.json()?;
    let nbb = venue(&env, &ta, "nbb").await?;
    println!("W2c restrict nbb mid-b: venues_off {:?}, nbb {nbb:?}, venue_gen {}", s.off, st["venue_gen"]);
    if !s.off.iter().any(|x| x.starts_with("nbb:")) || nbb != Some((38, false)) || st["venue_gen"] != 2 {
        misses.push(format!("restrict mid-b: off {:?} nbb {nbb:?} venue_gen {}", s.off, st["venue_gen"]));
    }
    // b's other pages, one sync each, asked at b (frozen at the factory)
    for k in 1..8u64 {
        let s = sync(&env, &stranger, &ta, &[page(k)]).await?;
        halves.push((format!("b venues:{k} (mid-b, c set)"), s.burnt, s.attached));
        if !s.synced || !s.refused.is_empty() {
            misses.push(format!("b venues:{k}: synced {} refused {:?}", s.synced, s.refused));
        }
    }
    for (id, want) in
        [("aab", Some((63, true))), ("bbg", Some((233, true))), ("aaa", None), ("kpp", Some((37, true)))]
    {
        let got = venue(&env, &ta, id).await?;
        if got != want {
            misses.push(format!("b complete: {id} {got:?}, want {want:?}"));
        }
    }
    let ev: Vec<Value> = env.worker.view(&ta, "get_effective_venues").await?.json()?;
    let orderable = ev.iter().find(|v| v["id"] == "aab").map(|v| v["orderable"].clone());
    if orderable != Some(json!(false)) {
        misses.push(format!("aab's patch: orderable {orderable:?}"));
    }
    // c, a page a sync; the 8th completes c and drops nbb, so from then the restriction still published on it names
    // no venue of the account's: refused `unknown_venue`, as any restriction on an id the table doesn't hold
    for k in 0..8u64 {
        let s = sync(&env, &stranger, &ta, &[page(k)]).await?;
        halves.push((format!("c venues:{k}"), s.burnt, s.attached));
        let stale =
            |r: &String| k == 7 && r.starts_with("restrict:venues:nbb@") && r.ends_with(":unknown_venue");
        if !s.synced || s.refused.iter().any(|r| !stale(r)) {
            misses.push(format!("c venues:{k}: synced {} refused {:?}", s.synced, s.refused));
        }
    }
    let st: Value = env.worker.view(&ta, "get_platform_state").await?.json()?;
    if st["venue_gen"] != 3 {
        misses.push(format!("venue_gen {} after c", st["venue_gen"]));
    }
    for (id, want) in [
        ("kpp", Some((35, true))),
        ("aab", Some((72, true))),
        ("ccf", Some((182, true))),
        ("nbb", None),
        ("bbg", None),
    ] {
        let got = venue(&env, &ta, id).await?;
        if got != want {
            misses.push(format!("c complete: {id} {got:?}, want {want:?}"));
        }
    }
    for (what, b, att) in halves {
        println!("W2c {what}: {b:.3} TGas of half {:.3}", att / 2.0);
        if b > att / 2.0 {
            misses.push(format!("{what}: {b:.3} > half of {att:.3}"));
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
    Ok(())
}
