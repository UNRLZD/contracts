//! Review M2 (docs/audit/v170-wp0-review.md): the create path every new 1.7.0 account takes on mainnet
//! (factory code kind `platform`, not lazy) on the real wasm, at the published config's ceiling. Both
//! doors (`create_account`, the owner-signed `create_via_intents` → `on_auth`), each with and without
//! an automation key, under six configs at the init read's bounds (C70-77 §4, row G4: the restrictions at most R,
//! the 8 narrowing pages at most N_INIT, then at most one additive page, K_INIT, doc §A.2 a; the 1.6-era 16 KiB
//! whole-view bound and its `fire_terms` padding are gone: `fire_terms` is stored, never in the init read):
//! (A) every item kind of v170_config.rs `full_config` (overlay venues to the account's applied bound, base
//! patches, taxed templates filling the narrowing pages to N_INIT, limits, features, fee keys, 24 relayer keys,
//! 1Click, home chains, co-signers, and its restrictions); (B, C, D) the same with the restriction set filled to
//! R by relayer refusals, feature switch-offs or limit lowerings, items `init` applies; (E, F) no pages, the
//! restriction set at R of relayer refusals or 1Click key removals. Each create must succeed with no failed
//! receipt and `init` must log `config_allocated`; the read `init` got (its `platform.config`) is measured. Its receipt's burn, extrapolated to a 2.0 MB wasm, must fit
//! TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN (factory/src/lib.rs), the part of `init`'s gas that
//! isn't handed on. The receipt's burn also counts the batch's other actions (create, transfer, global
//! code, keys), so the check is conservative.
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::Standard;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type Pages = BTreeMap<String, Option<String>>;

/// Mirrors of factory/src/lib.rs (pinned below against the gas the factory attaches to `init`).
const BURN_INIT_PLATFORM: u64 = 85 * TGAS;
const TA_LOAD_GAS: u64 = 35_445_963 + 1_089_295 * 2_000_000;
const GAS_MARGIN: u64 = 2 * TGAS;
const GAS_INIT_WRAP_REG: u64 = 10 * TGAS;
const GAS_INIT_REG_CB: u64 = TA_LOAD_GAS + 5 * TGAS;
/// C70-25 n2: the TA's BURN_AUTOMATION_CB is 5 TGas (was 3); C70-42 B2's 2x rule: 9, so cb_gas(9 + 2).
const GAS_INIT_AUTOMATION_CB: u64 = TA_LOAD_GAS + 11 * TGAS;
/// trading-account `cb_gas`'s loading cost per wasm byte (TA_LOAD_GAS's slope).
const LOAD_PER_BYTE: u64 = 1_089_295;
const WASM_MAX_BYTES: u64 = 2_000_000;
/// mainnet intents.near 0.4.2, the pinned fixture (factory_v13.rs).
const INTENTS_HASH: &str = "HUJ89jxFhsXF17XS8L5kmxz7te8AKfdWw2xzrVYo7aoj";
const DEPOSIT: u128 = 3 * NEAR;

fn key(i: u8) -> String {
    format!("ed25519:{}", bs58::encode([i.max(1); 32]).into_string())
}

/// Keys no other table uses (the relayer refusals of config B).
fn refusal_key(i: u8) -> String {
    let mut b = [0xabu8; 32];
    b[0] = i;
    format!("ed25519:{}", bs58::encode(b).into_string())
}

/// The 20 pages (C70-77) of v170_config.rs `full_config`'s sections with `overlays` overlay venues (on
/// `venues:0..`, generation 1), the base patches on this Env's DCL and Plach rows, the 1Click keys at the factory's
/// first indices; the narrowing pages filled to N_INIT (`fill_narrowing`). Every compiled page is named (`null` when
/// the config has none), so a set replaces the whole config.
fn sections(env: &Env, overlays: usize) -> Pages {
    let mut p = sections_raw(env, overlays);
    fill_narrowing(&mut p, 0);
    p
}

/// `sections` before the narrowing fill (the 16 taxed templates the account applies).
fn sections_raw(env: &Env, overlays: usize) -> Pages {
    let mut venues = vec![
        json!({"id": env.dcl.id(), "max_gas_tgas": 200, "leg2_min_gas_tgas": 20}),
        json!({"id": env.plach.id(), "programs": ["slimedragon.near/xyk", "other.near/clmm"]}),
    ];
    for i in 0..overlays {
        venues.push(json!({"id": format!("venue{i:03}.near"), "idx": i, "family": "RheaDcl",
            "max_gas_tgas": 200, "orderable": i % 2 == 0, "token_rule": {"under": ["tkn.near"], "exact": []}}));
    }
    let taxed: Vec<Value> = (0..16)
        .map(|i| json!({"suffix": format!("pad{i:02}.near"), "kind": "Nearly", "view_gas_tgas": 5 + i % 10}))
        .collect();
    let keys = |n: u8, from: u8, idx0: u8| -> Vec<Value> {
        (0..n).map(|i| json!({"idx": idx0 + i, "key": key(from + i)})).collect()
    };
    let s = json!({
        "venues": venues,
        "taxed": taxed,
        "limits": {"max_open_orders": "200", "sweep_batch": "20", "builder_max_fee": "500",
                   "order_fires_per_day": "2000", "cont_noop_per_day": "300"},
        "features": {"off": [1, 4, 40]},
        "fee": {"fee_bps": 80, "recipient": "vault.near", "fee_keys": [key(200), key(201), key(202), key(203)]},
        "relayer": {"keys": keys(24, 32, 32)},
        "oneclick": {"keys": keys(3, 100, 1), "max_slippage_bps": 120, "max_loss_bps": 40},
        "home": {"chains": ["eth", "base", "arb", "gnosis", "bera", "pol", "bsc", "op", "avax", "sonic"]},
        "cosign": {"relayer": {"keys": keys(8, 1, 16), "k": 2}, "max_age": 30},
    });
    pages::pages_of(&s, 1)
}

/// The 8 narrowing pages' serialized sum (factory `E_INIT_SIZE` counts it).
fn narrowing_bytes(p: &Pages) -> usize {
    pages::NARROWING.iter().map(|n| p[*n].as_deref().map_or(0, pages::page_bytes)).sum()
}

/// Lengthens `taxed` with templates past the account's 16 (each still read, then refused `too_many`) until the
/// narrowing pages' sum is the most that stays within N_INIT, plus `over` more bytes (one past = E_INIT_SIZE).
fn fill_narrowing(p: &mut Pages, over: usize) {
    fill_to(p, pages::N_INIT + over);
}

/// `fill_narrowing` to `cap` bytes (at least the pages' own sum).
fn fill_to(p: &mut Pages, cap: usize) {
    let mut taxed: Vec<Value> = serde_json::from_str(p["taxed"].as_deref().unwrap_or("[]")).unwrap();
    let set = |p: &mut Pages, t: &Vec<Value>| {
        p.insert("taxed".into(), Some(Value::Array(t.clone()).to_string()));
    };
    for i in 0.. {
        taxed.push(json!({"suffix": format!("x{i:03}.near"), "kind": "Nearly", "view_gas_tgas": 5}));
        set(p, &taxed);
        if narrowing_bytes(p) > cap {
            taxed.pop();
            set(p, &taxed);
            break;
        }
    }
    // the rest in the last templates' suffixes (each an account id of at most 64 bytes)
    let mut room = cap - narrowing_bytes(p);
    for t in taxed.iter_mut().rev() {
        if room == 0 {
            break;
        }
        let s = t["suffix"].as_str().unwrap().to_string();
        let grow = room.min(64 - s.len());
        t["suffix"] = json!(format!("{}{}.near", s.trim_end_matches(".near"), "z".repeat(grow)));
        room -= grow;
    }
    set(p, &taxed);
    assert_eq!(narrowing_bytes(p), cap, "the narrowing pages at {cap} B");
}

/// Every compiled page `null`: the config with no pages.
fn no_pages() -> Pages {
    pages::PAGES.iter().map(|p| (p.to_string(), None)).collect()
}

/// v170_config.rs `full_config`'s restrictions, on this Env's rows (one item per call's `items`).
fn restrictions(env: &Env) -> Vec<Value> {
    let mut r = vec![
        json!({"venues": {"id": env.rhea.id(), "enabled": false}}),
        json!({"venues": {"id": env.plach.id(), "programs_removed": ["other.near/clmm"]}}),
        json!({"fee": {"fee_bps": 60}}),
        json!({"oneclick": {"key": {"idx": 1, "key": key(100)}, "removed": true}}),
        json!({"home": {"chain": "sonic", "removed": true}}),
        json!({"cosign": {"max_age": 15}}),
    ];
    for i in 0..10u8 {
        r.push(json!({"limits": {"name": "max_open_orders", "value": (100 + i as u32).to_string()}}));
        r.push(json!({"relayer": {"key": key(32 + i), "idx": 32 + i, "refused": true}}));
    }
    r
}

async fn admin(env: &Env, method: &str, args: Value) -> anyhow::Result<ExecutionFinalResult> {
    Ok(env
        .admin
        .call(env.factory.id(), method)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)
}

/// The restriction set as every read carries it, and its serialized size (R counts it).
async fn restrict_len(env: &Env) -> anyhow::Result<(usize, Value)> {
    let v: Value = env
        .worker
        .view(env.factory.id(), "get_platform_pages")
        .args_json(json!({"pages": []}))
        .await?
        .json()?;
    Ok((v["restrict"].to_string().len(), v))
}

/// The factory's `seq` now.
async fn seq_now(env: &Env) -> anyhow::Result<Value> {
    Ok(restrict_len(env).await?.1["seq"].clone())
}

async fn set_pages(env: &Env, p: &Pages) -> anyhow::Result<ExecutionFinalResult> {
    admin(env, "set_platform_config", json!({ "pages": p })).await
}

/// Config A: the most overlay venues the account's applied bound takes (E_PC_SIZE past it, or the 224 overlay
/// indices of a generation), the narrowing pages at N_INIT (one byte past is E_INIT_SIZE), and the restrictions.
/// The init read then carries the restrictions, every narrowing page and the first published overlay page (K_INIT).
/// Returns the overlay count and the restrictions' `at`.
async fn publish_a(env: &Env) -> anyhow::Result<(usize, Value)> {
    let (mut lo, mut hi) = (0usize, 225usize);
    ok(set_pages(env, &sections(env, lo)).await?)?;
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        let r = set_pages(env, &sections(env, mid)).await?;
        if r.is_success() {
            lo = mid;
        } else {
            let e = format!("{:?}", r.failures());
            assert!(e.contains("E_PC_SIZE") || e.contains("E_VENUE_IDX"), "{mid} overlays: {e}");
            hi = mid;
        }
    }
    let mut over = sections(env, lo);
    fill_narrowing(&mut over, 1);
    assert_eq!(narrowing_bytes(&over), pages::N_INIT + 1);
    fails_with(&set_pages(env, &over).await?, "E_INIT_SIZE");
    ok(admin(env, "restrict_platform", json!({"items": restrictions(env)})).await?)?;
    let at = seq_now(env).await?;
    Ok((lo, at))
}

/// Configs B-F: `base` (every page named) with every restriction lifted but those at `keep` (config A's), and
/// the restriction set filled to R with `item(0..cap)` restrictions; when `cap` doesn't stop it first, one item
/// more is E_RESTRICT_SIZE. Returns the items added.
async fn publish_fill(
    env: &Env,
    base: &Pages,
    keep: Option<&Value>,
    item: impl Fn(u32) -> Value,
    cap: u32,
) -> anyhow::Result<u32> {
    let (_, v) = restrict_len(env).await?;
    let mut lifted: Vec<Value> = v["restrict"].as_array().unwrap().iter().map(|r| r["at"].clone()).collect();
    lifted.retain(|at| Some(at) != keep);
    lifted.dedup();
    for at in lifted {
        ok(admin(env, "lift_restriction", json!({"seq": at})).await?)?;
    }
    ok(set_pages(env, base).await?)?;
    let mut next = 0u32;
    while next < cap {
        // one item in the set: {"at":"N",<item>} and a comma, plus room for the factory's fill (idx, gen)
        let mut probe = item(next);
        probe["at"] = json!("9999");
        let size = probe.to_string().len() + 16;
        let n = (((pages::MAX_RESTRICT_BYTES - restrict_len(env).await?.0) / size) as u32).min(cap - next);
        if n == 0 {
            break;
        }
        let items: Vec<Value> = (next..next + n).map(&item).collect();
        ok(admin(env, "restrict_platform", json!({"items": items})).await?)?;
        next += n;
    }
    // one at a time to the last that fits
    while next < cap {
        let r = admin(env, "restrict_platform", json!({"items": [item(next)]})).await?;
        if !r.is_success() {
            fails_with(&r, "E_RESTRICT_SIZE");
            break;
        }
        next += 1;
    }
    Ok(next)
}

/// Config B's fill: relayer refusals at free slots (56..255).
fn refusal(i: u32) -> Value {
    let idx = 56 + i as u8;
    json!({"relayer": {"key": refusal_key(idx), "idx": idx, "refused": true}})
}

/// Config C's fill: feature switch-offs, the smallest restriction items (the most per byte).
fn feature_off(i: u32) -> Value {
    json!({"features": {"bit": i, "on": false}})
}

/// Config E's fill: relayer refusals at every slot (0..255), the bound keys by their own key.
fn refusal_any(i: u32) -> Value {
    let idx = i as u8;
    let k = if (32..56).contains(&idx) { key(idx) } else { refusal_key(idx) };
    json!({"relayer": {"key": k, "idx": idx, "refused": true}})
}

/// Config F's fill: 1Click key removals at the next free indices (idx 0 reserved; config A binds 1..4).
fn oneclick_off(i: u32) -> Value {
    let idx = 4 + i as u16;
    let mut b = [0xcdu8; 32];
    b[..2].copy_from_slice(&idx.to_le_bytes());
    let k = format!("ed25519:{}", bs58::encode(b).into_string());
    json!({"oneclick": {"key": {"idx": idx, "key": k}, "removed": true}})
}

/// Config D's fill: limit lowerings, each a distinct text (factory/src/platform.rs LIMITS ranges).
fn limit(i: u32) -> Value {
    let (name, v) = if i < 193 { ("max_open_orders", 64 + i) } else { ("max_trigger_meta", 256 + i - 193) };
    json!({"limits": {"name": name, "value": v.to_string()}})
}

/// What a create installs: no automation key, one (an allowance key, as the terminal sends), or every
/// bounded input at its ceiling: MAX_DEVICE_KEYS (4) device keys, caps, and an automation gas key with
/// MAX_LANES (16) lanes and a weekly limit (factory/src/lib.rs `check_keys`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Keys {
    None,
    Auto,
    Ceiling,
}

impl Keys {
    fn devices(self) -> Vec<String> {
        let n = if self == Keys::Ceiling { 4 } else { 1 };
        (0..n).map(|_| pk_str(&SecretKey::from_random(KeyType::ED25519).public_key())).collect()
    }

    fn automation(self) -> Value {
        let pk = SecretKey::from_random(KeyType::ED25519).public_key();
        match self {
            Keys::None => Value::Null,
            Keys::Auto => json!({"public_key": pk, "allowance": NEAR.to_string()}),
            Keys::Ceiling => {
                json!({"public_key": pk, "allowance": "0", "weekly_yocto": (5 * NEAR).to_string(),
                "lanes": 16})
            }
        }
    }
}

/// The real intents.near (the signed door's verifier), with wNEAR registered for it and the factory.
async fn intents(env: &Env) -> anyhow::Result<Contract> {
    let p = format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR"));
    let code = std::fs::read(&p)?;
    assert_eq!(code_hash(&code), INTENTS_HASH);
    intents_with(env, &code).await
}

/// `intents` on `code` at intents.near.
async fn intents_with(env: &Env, code: &[u8]) -> anyhow::Result<Contract> {
    let intents = install_code(&env.worker, "intents.near", code).await?;
    ok(intents
        .call("new")
        .args_json(
            json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()},
            "roles": {"super_admins": [env.root.id()], "admins": {}, "grantees": {}}}}),
        )
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    for a in [intents.id(), env.root.id(), env.factory.id()] {
        ok(env
            .root
            .call(env.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": a}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
    }
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(100))
        .transact()
        .await?)?;
    Ok(intents)
}

/// `create_account` (plain door) for a fresh owner, at 300 TGas: init gets the factory's fixed
/// `init_gas` whatever the caller attaches, so this measures init; the terminal's own gas (read from its
/// source) is terminal_plain_door_gas.
async fn create_plain(
    env: &Env,
    name: &str,
    keys: Keys,
    deposit: u128,
) -> anyhow::Result<(ExecutionFinalResult, AccountId, AccountId)> {
    create_from(env, &sub(&env.root, name, 30 * NEAR).await?, keys, deposit, 300).await
}

/// `create_account` (plain door) by `ow`, with `tgas` attached.
async fn create_from(
    env: &Env,
    ow: &Account,
    keys: Keys,
    deposit: u128,
    tgas: u64,
) -> anyhow::Result<(ExecutionFinalResult, AccountId, AccountId)> {
    let r = ow
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_keys": keys.devices(), "caps": caps_json((NEAR, 2 * NEAR)),
            "automation": keys.automation()}))
        .deposit(NearToken::from_yoctonear(deposit))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?;
    Ok((r, env.account_for(ow.id()).await?, ow.id().clone()))
}

/// The owner-signed door: an intents `auth_call` signed by a fresh ed25519 owner (NEP-413), relayed.
async fn create_signed(
    env: &Env,
    intents: &Contract,
    relayer: &Account,
    name: &str,
    keys: Keys,
    deposit: u128,
) -> anyhow::Result<(ExecutionFinalResult, AccountId, AccountId)> {
    create_signed_gas(env, intents, relayer, name, keys, deposit, None, None).await
}

/// The signed door with the payload's `min_gas` set (None: the factory's `min_auth_gas`).
#[allow(clippy::too_many_arguments)]
async fn create_signed_gas(
    env: &Env,
    intents: &Contract,
    relayer: &Account,
    name: &str,
    keys: Keys,
    deposit: u128,
    min_gas: Option<u64>,
    approve_builder: Option<&Value>,
) -> anyhow::Result<(ExecutionFinalResult, AccountId, AccountId)> {
    let s = Signer::ed25519(name);
    let c = (keys, deposit, min_gas, approve_builder);
    create_signed_as(env, intents, relayer, (&s, Standard::Nep413, name), c, 300).await
}

/// The signed door for `(signer, standard, name)` (`name` seeds the nonce), `(keys, deposit, min_gas, approval)` as
/// `create_signed_gas` takes them, relayed with `relay_tgas` attached to `create_via_intents`.
async fn create_signed_as(
    env: &Env,
    intents: &Contract,
    relayer: &Account,
    (s, standard, name): (&Signer, Standard, &str),
    (keys, deposit, min_gas, approve_builder): (Keys, u128, Option<u64>, Option<&Value>),
    relay_tgas: u64,
) -> anyhow::Result<(ExecutionFinalResult, AccountId, AccountId)> {
    let owner = s.owner_id();
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": intents.id(), "amount": (deposit + NEAR).to_string(), "msg": owner}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let mp =
        signed_create(env, intents, (s, standard, name), (keys, deposit, min_gas, approve_builder)).await?;
    let r = relayer
        .call(env.factory.id(), "create_via_intents")
        .args_json(json!({"signed": mp}))
        .deposit(NearToken::from_millinear(10))
        .gas(Gas::from_tgas(relay_tgas))
        .transact()
        .await?;
    let owner: AccountId = owner.parse()?;
    Ok((r, env.account_for(&owner).await?, relayer.id().clone()))
}

/// The creation payload `create_signed_as` relays: one `auth_call` to the factory signed by `s` with `standard`, a
/// fresh intents nonce (seeded by `name`), the deadline 5 minutes out.
async fn signed_create(
    env: &Env,
    intents: &Contract,
    (s, standard, name): (&Signer, Standard, &str),
    (keys, deposit, min_gas, approve_builder): (Keys, u128, Option<u64>, Option<&Value>),
) -> anyhow::Result<owner_auth::MultiPayload> {
    let owner = s.owner_id();
    let caps = if keys == Keys::Ceiling { caps_json((NEAR, 2 * NEAR)) } else { Value::Null };
    // `lanes` is a v2 field (factory/src/lib.rs `parse_create_msg`)
    let v = if keys == Keys::Ceiling || approve_builder.is_some() { 2 } else { 1 };
    let mut msg =
        json!({"v": v, "device_public_keys": keys.devices(), "caps": caps, "automation": keys.automation()});
    if let Some(a) = approve_builder {
        msg["approve_builder"] = a.clone();
    }
    let msg = msg.to_string();
    let min_gas = match min_gas {
        Some(g) => json!(g.to_string()),
        None => env.worker.view(env.factory.id(), "get_signed_config").await?.json::<Value>()?
            ["min_auth_gas"]
            .clone(),
    };
    let salt: String = env.worker.view(intents.id(), "current_salt").await?.json()?;
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt[2 * i..2 * i + 2], 16).unwrap());
    let deadline = env.now_ns().await? + 5 * 60_000_000_000;
    let mut rnd = [7u8; 15];
    rnd[..name.len().min(15)].copy_from_slice(&name.as_bytes()[..name.len().min(15)]);
    let items = json!([{"intent": "auth_call", "contract_id": env.factory.id(), "msg": msg,
        "attached_deposit": deposit.to_string(), "min_gas": min_gas}])
    .to_string();
    Ok(s.sign_intents(
        standard,
        &BodySpec {
            signer_id: owner,
            verifying_contract: intents.id().to_string(),
            deadline_ns: deadline,
            nonce: owner_auth::versioned_nonce(salt, deadline, rnd),
            items_json: items,
        },
    ))
}

/// Checks one create and returns init's receipt burn and its extrapolation to a 2.0 MB wasm (TGas).
async fn check_create(
    env: &Env,
    case: &str,
    (r, acc, sender): (ExecutionFinalResult, AccountId, AccountId),
    auto: bool,
    wasm_len: u64,
    seq: &Value,
) -> anyhow::Result<(f64, f64)> {
    // C70-77 G4: the read `init` got (`platform.config`, factory `init_read`), the gas the factory attached to the
    // batch's `init` and what the batch burnt, printed before the outcome is asserted (a failed init is the finding)
    let st = env.tx_status(&r.outcome().transaction_hash.to_string(), &sender).await?;
    let batch = st["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rc| {
            rc["receiver_id"] == json!(acc)
                && rc["receipt"]["Action"]["actions"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x["FunctionCall"]["method_name"] == "init"))
        })
        .unwrap_or_else(|| panic!("{case}: no init call in the batch"))
        .clone();
    let init_call = batch["receipt"]["Action"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["FunctionCall"]["method_name"] == "init")
        .unwrap()
        .clone();
    let attached = init_call["FunctionCall"]["gas"].as_u64().expect("init's gas");
    let batch_burn = st["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == batch["receipt_id"])
        .and_then(|o| o["outcome"]["gas_burnt"].as_u64())
        .unwrap_or(0);
    use base64::Engine;
    let args = base64::engine::general_purpose::STANDARD
        .decode(init_call["FunctionCall"]["args"].as_str().unwrap())?;
    let args: Value = serde_json::from_slice(&args)?;
    let config =
        args["platform"]["config"].as_str().unwrap_or_else(|| panic!("{case}: init got no read")).to_string();
    let read: Value = serde_json::from_str(&config)?;
    let carried = read["pages"].as_object().unwrap().len();
    let narrowing: usize =
        pages::NARROWING.iter().map(|n| read["pages"][*n].as_str().map_or(0, pages::page_bytes)).sum();
    println!(
        "G4 {case}: init read {} B of INIT_BYTES {} (restrict {} B of R {}, narrowing {narrowing} B of N_INIT {}, \
         {carried} pages carried); the account batch burnt {:.3} TGas, init attached {:.3} TGas; outcome {}",
        config.len(),
        pages::INIT_BYTES,
        read["restrict"].to_string().len(),
        pages::MAX_RESTRICT_BYTES,
        pages::N_INIT,
        batch_burn as f64 / 1e12,
        attached as f64 / 1e12,
        if r.receipt_failures().is_empty() { "ok" } else { "FAILED" }
    );
    if !r.is_success() || !r.receipt_failures().is_empty() {
        let first = r
            .receipt_failures()
            .first()
            .map(|o| format!("{} {:?}", o.executor_id, (*o).clone().into_result().err()));
        anyhow::bail!(
            "{case}: create failed: init read {} B, the account batch burnt {:.3} TGas of init's {:.3}; first failure {first:?}",
            config.len(),
            batch_burn as f64 / 1e12,
            attached as f64 / 1e12
        );
    }
    let init = r
        .receipt_outcomes()
        .iter()
        .find(|o| o.executor_id == acc && o.logs.iter().any(|l| l.contains("\"event\":\"config_allocated\"")))
        .unwrap_or_else(|| panic!("{case}: no config_allocated on {acc}: {:?}", r.logs()));
    let burn = init.gas_burnt.as_gas();
    // C70-77 G4: the pages the init read left unread
    let alloc_ev = init
        .logs
        .iter()
        .find_map(|l| l.strip_prefix("EVENT_JSON:").filter(|j| j.contains("config_allocated")))
        .map(|j| serde_json::from_str::<Value>(j).unwrap()["data"].clone())
        .unwrap();
    assert!(
        config.len() <= pages::INIT_BYTES,
        "{case}: the init read is {} B, past INIT_BYTES",
        config.len()
    );
    assert_eq!(alloc_ev["unread"], json!(20 - carried), "{case}: unread = the pages the read left out");
    let on_acc: Vec<String> = r
        .receipt_outcomes()
        .iter()
        .filter(|o| o.executor_id == acc)
        .map(|o| format!("{:.3}", o.gas_burnt.as_gas() as f64 / 1e12))
        .collect();
    println!(
        "{case}: init read {} B of INIT_BYTES {} (restrict {} B, {carried} pages carried, unread {}); account receipts \
         burn {on_acc:?} TGas",
        config.len(),
        pages::INIT_BYTES,
        read["restrict"].to_string().len(),
        alloc_ev["unread"]
    );
    let own = TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN;
    let handed_on = GAS_INIT_WRAP_REG + GAS_INIT_REG_CB + if auto { GAS_INIT_AUTOMATION_CB } else { 0 };
    assert_eq!(attached, own + handed_on, "{case}: the factory's init gas is not this file's mirror");
    let at_2mb = burn + WASM_MAX_BYTES.saturating_sub(wasm_len) * LOAD_PER_BYTE;
    let t = |g: u64| g as f64 / 1e12;
    // the receipt's profile: action costs (the batch's own actions and the receipts init sends) vs
    // the wasm's host costs
    let profile = st["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| {
            o["outcome"]["executor_id"] == json!(acc)
                && o["outcome"]["logs"].to_string().contains("config_allocated")
        })
        .map(|o| o["outcome"]["metadata"]["gas_profile"].as_array().cloned().unwrap_or_default())
        .unwrap_or_default();
    let by = |cat: &str| -> u64 {
        profile
            .iter()
            .filter(|p| p["cost_category"] == cat)
            .filter_map(|p| p["gas_used"].as_str().and_then(|g| g.parse::<u64>().ok()))
            .sum()
    };
    println!(
        "{case}: init receipt burn {:.3} TGas at {wasm_len} B, {:.3} at 2.0 MB; bound {:.3} (attached {:.3}); \
         profile: action {:.3}, wasm host {:.3}",
        t(burn),
        t(at_2mb),
        t(own),
        t(attached),
        t(by("ACTION_COST")),
        t(by("WASM_HOST_COST"))
    );
    // print only: the batch's actions, every profile line of its receipt, and the receipts `init` sent (G4 init's own
    // use is read from these lines: the batch's actions are the factory's, the receipts init sends are init's)
    let kinds: Vec<String> = batch["receipt"]["Action"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| match a {
            Value::Object(m) => m.keys().next().cloned().unwrap_or_default(),
            other => other.to_string(),
        })
        .collect();
    println!("PROFILE {case}: batch actions {kinds:?}; receipt gas_burnt {batch_burn}");
    let pc: Value = reqwest::Client::new()
        .post(env.worker.rpc_addr())
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_protocol_config",
            "params": {"finality": "final"}}))
        .send()
        .await?
        .json()
        .await?;
    let tc = &pc["result"]["runtime_config"]["transaction_costs"];
    println!(
        "PROFILE {case}: protocol {} fees: receipt {} action_creation {}",
        pc["result"]["protocol_version"], tc["action_receipt_creation_config"], tc["action_creation_config"]
    );
    for p in &profile {
        println!("PROFILE {case}: {} {} {}", p["cost_category"], p["cost"], p["gas_used"]);
    }
    let batch_out = st["receipts_outcome"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == batch["receipt_id"])
        .map(|o| o["outcome"]["receipt_ids"].clone())
        .unwrap_or_default();
    for rc in st["receipts"].as_array().unwrap() {
        if batch_out.as_array().is_some_and(|ids| ids.contains(&rc["receipt_id"])) {
            let acts: Vec<String> = rc["receipt"]["Action"]["actions"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|x| match x {
                            Value::Object(m) => {
                                let (k, v) = m.iter().next().unwrap();
                                format!("{k}({} gas {})", v["method_name"], v["gas"])
                            }
                            other => other.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            println!("PROFILE {case}: init sent -> {} {acts:?}", rc["receiver_id"]);
        }
    }
    let ps: Value = env.worker.view(&acc, "get_platform_state").await?.json()?;
    assert_eq!(&ps["seq"], seq, "{case}: created under the published config");
    assert_eq!(ps["allocated"], true, "{case}");
    Ok((t(burn), t(at_2mb)))
}

#[tokio::test]
async fn m2_platform_kind_create_fits_init_gas() -> anyhow::Result<()> {
    let env = Env::new().await?;
    assert!(!env.legacy_code, "this build is 1.7.0");
    let kind: Value = env.worker.view(env.factory.id(), "get_code_kind").await?.json()?;
    assert_eq!(kind, json!({"platform": true, "lazy": false}), "Env sets mainnet's kind");
    // the signed door needs the hash flagged 1.6.0+, as mainnet's admin sets it (with the same kind)
    ok(admin(
        &env,
        "set_code_hash",
        json!({"code_hash": env.code_hash, "signed_code": true, "code_kind": PLATFORM_KIND}),
    )
    .await?)?;
    let intents = intents(&env).await?;
    let relayer = sub(&env.root, "relayer", 50 * NEAR).await?;
    let wasm_len = out("trading_account").len() as u64;
    let mut burns = vec![];
    let mut failed: Vec<String> = vec![];
    let (overlays, a_at) = publish_a(&env).await?;
    let (full, none) = (sections(&env, overlays), no_pages());
    let keep = Some(&a_at);
    for cfg in ["a", "b", "c", "d", "e", "f"] {
        let what = match cfg {
            "a" => format!("config A: {overlays} overlay venues, {} restrictions", restrictions(&env).len()),
            "b" => format!(
                "config B: A + {} relayer refusals",
                publish_fill(&env, &full, keep, refusal, 199).await?
            ),
            "c" => format!(
                "config C: A + {} feature offs",
                publish_fill(&env, &full, keep, feature_off, 4096).await?
            ),
            "d" => format!(
                "config D: A + {} limit lowerings",
                publish_fill(&env, &full, keep, limit, 961).await?
            ),
            // the last two drop every page (relayer and fee keys are retired for good): the read is all
            // restrictions of one heavy kind
            "e" => format!(
                "config E: {} relayer refusals only",
                publish_fill(&env, &none, None, refusal_any, 255).await?
            ),
            _ => format!(
                "config F: {} 1Click removals only",
                publish_fill(&env, &none, None, oneclick_off, 252).await?
            ),
        };
        let (rlen, view) = restrict_len(&env).await?;
        println!(
            "{what}; restrict {rlen} B of R {}, narrowing pages {} B of N_INIT {}, seq {}",
            pages::MAX_RESTRICT_BYTES,
            narrowing_bytes(&if cfg < "e" { full.clone() } else { no_pages() }),
            pages::N_INIT,
            view["seq"]
        );
        for (i, keys) in [Keys::None, Keys::Auto, Keys::Ceiling].into_iter().enumerate() {
            let (tag, auto) = (format!("{cfg}{i}"), keys != Keys::None);
            let case = format!("{cfg} plain {keys:?}");
            let c = create_plain(&env, &format!("p{tag}"), keys, DEPOSIT).await?;
            match check_create(&env, &case, c, auto, wasm_len, &view["seq"]).await {
                Ok(b) => burns.push((case.clone(), b)),
                Err(e) => failed.push(e.to_string()),
            }
            let case = format!("{cfg} signed {keys:?}");
            let c =
                create_signed(&env, &intents, &relayer, &format!("pc-signed-{tag}"), keys, DEPOSIT).await?;
            match check_create(&env, &case, c, auto, wasm_len, &view["seq"]).await {
                Ok(b) => burns.push((case.clone(), b)),
                Err(e) => failed.push(e.to_string()),
            }
        }
    }
    // every case measured first, then the bound
    let bound = (TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN) as f64 / 1e12;
    for (case, (b, at)) in &burns {
        println!("MEASURED {case}: {b:.3} TGas, {at:.3} at 2.0 MB (bound {bound:.3})");
    }
    for f in &failed {
        println!("FAILED {f}");
    }
    for (case, (_, at)) in &burns {
        assert!(*at <= bound, "{case}: init burns {at:.3} TGas at 2.0 MB, past {bound:.3}");
    }
    assert!(
        failed.is_empty(),
        "{} of {} creates failed: {failed:?}",
        failed.len(),
        failed.len() + burns.len()
    );
    Ok(())
}

/// The additive pages (C70-77 §1.3 order) `init` leaves out on `acc`: their `read` seq is 0 (`get_platform_state`).
async fn unread_pages(env: &Env, acc: &AccountId) -> anyhow::Result<Vec<String>> {
    let ps: Value = env.worker.view(acc, "get_platform_state").await?.json()?;
    Ok(ps["pages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["read"] == "0")
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect())
}

/// What K_INIT (1) leaves out of an init read under `p`: every additive page after the first one published (none when
/// no additive page is).
fn left_out(p: &Pages) -> Vec<String> {
    let additive: Vec<&str> = pages::PAGES[1..9].iter().chain(pages::PAGES[16..20].iter()).copied().collect();
    match additive.iter().position(|n| p[*n].is_some()) {
        Some(i) => additive[i + 1..].iter().map(|n| n.to_string()).collect(),
        None => vec![],
    }
}

/// G4 (C70-77 doc §A.2 a, CTO ruling 18 Nov 09:28Z: K_INIT 1), where the init read lands: config A (the overlay
/// venues to the account's applied bound, the narrowing pages at N_INIT, A's restrictions) creates on the plain door
/// with the init read carrying the first published overlay page alone beside the restrictions and the narrowing pages
/// (every additive page after it unread: 11 with every one published); with `venues:0..2` removed it carries them as
/// null up to `venues:3`. Each create within the factory's init bound. Red on the parent: config A's init read
/// carries 3 overlay pages (84 entries) and `init` runs out of its gas.
#[tokio::test]
async fn g4_init_read_landing() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let wasm_len = out("trading_account").len() as u64;
    let (overlays, _) = publish_a(&env).await?;
    let mut p = sections(&env, overlays);
    let bound = (TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN) as f64 / 1e12;
    let mut rows = vec![];
    let mut failed = vec![];
    for removed in [0usize, 3] {
        for k in 0..removed {
            p.insert(format!("venues:{k}"), None);
        }
        ok(set_pages(&env, &p).await?)?;
        let seq = restrict_len(&env).await?.1["seq"].clone();
        let want = left_out(&p);
        let case = format!("G4 config A ({overlays} overlay venues), venues:0..{removed} removed");
        let c = create_plain(&env, &format!("g4-{removed}"), Keys::None, DEPOSIT).await?;
        let acc = c.1.clone();
        match check_create(&env, &case, c, false, wasm_len, &seq).await {
            Ok((b, at)) => {
                let unread = unread_pages(&env, &acc).await?;
                println!("G4 STEP {case}: lands, init {b:.3} TGas ({at:.3} at 2.0 MB, bound {bound:.3}); unread {unread:?}");
                rows.push((case, at, unread, want));
            }
            Err(e) => failed.push(e.to_string()),
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
    for (case, at, unread, want) in rows {
        assert_eq!(
            unread, want,
            "{case}: init carries the first published additive page and nothing after it"
        );
        assert!(at <= bound, "{case}: init burns {at:.3} TGas at 2.0 MB, past {bound:.3}");
    }
    Ok(())
}

/// Restriction items for `restrict_platform` at R of the kinds `init` applies: the 16 venue patch slots on Rhea, relayer
/// refusals at slots 88.. (keys no page lists), then feature switch-offs; added until the factory refuses
/// E_RESTRICT_SIZE. Returns how many it took.
async fn restrict_to_r(env: &Env) -> anyhow::Result<usize> {
    let items: Vec<Value> = (0..16u32)
        .map(|i| json!({"venues": {"id": env.rhea.id(), "max_gas_tgas": 240 - i}}))
        .chain((88..=254u8).map(|s| json!({"relayer": {"key": refusal_key(s), "idx": s, "refused": true}})))
        .chain((0..256u32).map(feature_off))
        .collect();
    let mut added = 0;
    for c in items.chunks(40) {
        let r = admin(env, "restrict_platform", json!({ "items": c })).await?;
        if !r.is_success() {
            fails_with(&r, "E_RESTRICT_SIZE");
            for one in c {
                if !admin(env, "restrict_platform", json!({ "items": [one] })).await?.is_success() {
                    break;
                }
                added += 1;
            }
            break;
        }
        added += c.len();
    }
    Ok(added)
}

/// The largest valid overlay entry: the family that takes the most fields (AidolsCurve: a quote, 2 + 2 rule ids),
/// every flag and gas field at a value the account accepts, its ids `l` bytes long.
fn largest(i: u64, l: usize) -> Value {
    let id = |c: &str| format!("{}{i:03}.near", c.repeat(l - 8));
    json!({"id": id("r"), "idx": i, "family": {"AidolsCurve": "Near"}, "quote": id("q"),
        "orderable": true, "chain_leg": true, "relayer": true, "enabled": true, "max_gas_tgas": 250,
        "leg2_min_gas_tgas": 250, "storage_top_up_op": "50000000000000000000000",
        "token_rule": {"under": [id("u"), id("w")], "exact": [id("x"), id("y")]}})
}

/// Overlay page `k` of 28 `largest` entries at the longest ids that keep it within P.
fn largest_page(k: u64) -> String {
    let page = |l: usize| {
        let es: Vec<Value> = (28 * k..28 * k + 28).map(|i| largest(i, l)).collect();
        json!({"gen": 1, "entries": es}).to_string()
    };
    let l = (9..=64).rev().find(|l| pages::page_bytes(&page(*l)) <= pages::MAX_PAGE_BYTES).unwrap();
    page(l)
}

/// A secp256k1 key (the relayer page's costliest key kind) no other table uses.
fn secp(i: u32) -> String {
    let mut b = [0x3cu8; 64];
    b[..4].copy_from_slice(&i.to_le_bytes());
    format!("secp256k1:{}", bs58::encode(b).into_string())
}

/// G4's worst init reads (doc §A.2 a): R full of items `init` applies and the narrowing pages at N_INIT, with
/// (relayer) `relayer:0` of 56 secp256k1 additions (slots 32..87), the costliest additive kind, no overlay page; or
/// (overlay) `venues:0` of 28 `largest` entries at P and `venues:1` after it. Returns the pages, the first additive
/// page and the restrictions added.
async fn publish_worst(env: &Env, shape: &str) -> anyhow::Result<(Pages, &'static str, usize)> {
    let mut p = no_pages();
    fill_narrowing(&mut p, 0);
    let first = match shape {
        "relayer" => {
            let keys: Vec<Value> = (0..56u32).map(|i| json!({"idx": 32 + i, "key": secp(i)})).collect();
            p.insert("relayer:0".into(), Some(json!({"gen": 1, "keys": keys}).to_string()));
            "relayer:0"
        }
        _ => {
            p.insert("venues:0".into(), Some(largest_page(0)));
            p.insert("venues:1".into(), Some(largest_page(1)));
            "venues:0"
        }
    };
    ok(set_pages(env, &p).await?)?;
    let added = restrict_to_r(env).await?;
    Ok((p, first, added))
}

/// G4 (doc §A.2 a, the lead's measured worst 18 Nov): the costliest init reads the factory can publish under K_INIT,
/// on both doors with no key and with the ceiling's keys. R full of items `init` applies (the 16 venue patches,
/// relayer refusals at slots 88.., feature offs) and the narrowing pages at N_INIT (taxed templates), with:
/// (relayer) `relayer:0` of 56 secp256k1 additions (slots 32..87), the costliest additive kind, no overlay page;
/// (overlay) `venues:0` of 28 `largest` entries at P, `venues:1` after it, every entry of `venues:0` applied.
/// Each create lands, `init` carries the first published additive page and leaves the ones after it unread, and its
/// receipt's burn at 2.0 MB is within the factory's init budget (TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN) / 1.2.
/// Red on the parent: `init` carried every additive page that fit INIT_BYTES (config A's 11 pages burnt past its gas).
#[tokio::test]
async fn g4_create_worst_init_read() -> anyhow::Result<()> {
    let bound = (TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN) as f64 / 1e12;
    let mut rows = vec![];
    let mut failed = vec![];
    for shape in ["relayer", "overlay"] {
        let (env, intents, relayer) = doors().await?;
        let wasm_len = out("trading_account").len() as u64;
        let (p, first, added) = publish_worst(&env, shape).await?;
        let (rlen, view) = restrict_len(&env).await?;
        println!(
            "G4 worst {shape}: {added} restrictions, R {rlen} B of {}; narrowing {} B of N_INIT {}; {first} {} B of P {}",
            pages::MAX_RESTRICT_BYTES,
            narrowing_bytes(&p),
            pages::N_INIT,
            pages::page_bytes(p[first].as_deref().unwrap()),
            pages::MAX_PAGE_BYTES
        );
        let want = left_out(&p);
        let first_ids: Vec<String> = match shape {
            "overlay" => {
                let v: Value = serde_json::from_str(p[first].as_deref().unwrap())?;
                v["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| e["id"].as_str().unwrap().to_string())
                    .collect()
            }
            _ => vec![],
        };
        for (i, keys) in [Keys::None, Keys::Ceiling].into_iter().enumerate() {
            let auto = keys != Keys::None;
            for door in ["plain", "signed"] {
                let case = format!("G4 worst {shape} {door} {keys:?}");
                let c = match door {
                    "plain" => create_plain(&env, &format!("gw{i}"), keys, DEPOSIT).await?,
                    _ => {
                        create_signed(&env, &intents, &relayer, &format!("gw-signed-{i}"), keys, DEPOSIT)
                            .await?
                    }
                };
                let acc = c.1.clone();
                match check_create(&env, &case, c, auto, wasm_len, &view["seq"]).await {
                    Ok((b, at)) => {
                        let unread = unread_pages(&env, &acc).await?;
                        let venues: Vec<Value> = env.worker.view(&acc, "get_venues").await?.json()?;
                        let applied =
                            venues.iter().filter(|v| first_ids.iter().any(|id| v["id"] == *id)).count();
                        println!(
                            "MEASURED {case}: {b:.3} TGas, {at:.3} at 2.0 MB against the budget / 1.2 {:.3} (budget \
                             {bound:.3}); {first} entries applied {applied} of {}; unread {unread:?}",
                            bound / 1.2,
                            first_ids.len()
                        );
                        rows.push((case, at, unread, want.clone(), applied, first_ids.len()));
                    }
                    Err(e) => failed.push(e.to_string()),
                }
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
    // BURN_INIT_PLATFORM's own rule (factory/src/lib.rs): (measured worst at 2.0 MB - TA_LOAD_GAS) x 1.2, up to 5 TGas
    let worst = rows.iter().map(|r| r.1).fold(0.0_f64, f64::max);
    let rule = (((worst - TA_LOAD_GAS as f64 / 1e12) * 1.2) / 5.0).ceil() as u64 * 5;
    assert_eq!(
        BURN_INIT_PLATFORM / TGAS,
        rule,
        "BURN_INIT_PLATFORM {} is not its rule's {rule} ((worst {worst:.3} - TA_LOAD_GAS) x 1.2, up to 5)",
        BURN_INIT_PLATFORM / TGAS
    );
    for (case, at, unread, want, applied, listed) in rows {
        assert_eq!(
            unread, want,
            "{case}: init carries the first published additive page and nothing after it"
        );
        assert_eq!(applied, listed, "{case}: an entry of the carried overlay page was refused");
        assert!(
            at <= bound / 1.2,
            "{case}: init burns {at:.3} TGas at 2.0 MB, past the budget / 1.2 {:.3}",
            bound / 1.2
        );
    }
    Ok(())
}

/// C70-40: both doors carry one builder approval to `init`, which applies it; its burn fits the factory's `init` gas
/// on the heaviest of the m2 configs (A: the overlay venues and restrictions) with the ceiling's keys. Past 1%: the
/// signed door's precommit refuses it (`E_BUILDER_FEE`), the owner's intents funds untouched. Red at bd70765ce: no
/// `get_builders`.
#[tokio::test]
async fn c70_40_create_with_an_approval_fits_init_gas() -> anyhow::Result<()> {
    let env = Env::new().await?;
    ok(admin(
        &env,
        "set_code_hash",
        json!({"code_hash": env.code_hash, "signed_code": true, "code_kind": PLATFORM_KIND}),
    )
    .await?)?;
    let intents = intents(&env).await?;
    let relayer = sub(&env.root, "relayer", 50 * NEAR).await?;
    let wasm_len = out("trading_account").len() as u64;
    publish_a(&env).await?;
    let view = restrict_len(&env).await?.1;
    // the longest account: the heaviest record
    let longest = "a-builder-account-of-sixty-four-bytes-the-account-id-limit1.near";
    let a = json!({"builder": longest, "max_fee": 250});
    let bound = (TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN) as f64 / 1e12;
    for keys in [Keys::None, Keys::Auto, Keys::Ceiling] {
        let ow = sub(&env.root, &format!("bp{keys:?}").to_lowercase(), 30 * NEAR).await?;
        let r = ow
            .call(env.factory.id(), "create_account")
            .args_json(json!({"device_public_keys": keys.devices(), "caps": caps_json((NEAR, 2 * NEAR)),
                "automation": keys.automation(), "approve_builder": a}))
            .deposit(NearToken::from_yoctonear(DEPOSIT))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        let acc = env.account_for(ow.id()).await?;
        let c = (r, acc.clone(), ow.id().clone());
        let auto = keys != Keys::None;
        let (b, at) =
            check_create(&env, &format!("plain {keys:?} + approval"), c, auto, wasm_len, &view["seq"])
                .await?;
        println!("MEASURED plain {keys:?} + approval: {b:.3} TGas, {at:.3} at 2.0 MB (bound {bound:.3})");
        assert!(at <= bound, "{at}");
        let got: Vec<Value> = env.worker.view(&acc, "get_builders").await?.json()?;
        assert_eq!(got, vec![a.clone()]);
        let name = format!("bs-{keys:?}").to_lowercase();
        let c = create_signed_gas(&env, &intents, &relayer, &name, keys, DEPOSIT, None, Some(&a)).await?;
        let acc = c.1.clone();
        let (b, at) =
            check_create(&env, &format!("signed {keys:?} + approval"), c, auto, wasm_len, &view["seq"])
                .await?;
        println!("MEASURED signed {keys:?} + approval: {b:.3} TGas, {at:.3} at 2.0 MB (bound {bound:.3})");
        assert!(at <= bound, "{at}");
        let got: Vec<Value> = env.worker.view(&acc, "get_builders").await?.json()?;
        assert_eq!(got, vec![a.clone()]);
    }
    let over = json!({"builder": longest, "max_fee": 1_001});
    let (r, acc, _) =
        create_signed_gas(&env, &intents, &relayer, "bs-over", Keys::None, DEPOSIT, None, Some(&over))
            .await?;
    fails_with(&r, "E_BUILDER_FEE");
    assert!(env.worker.view_account(&acc).await.is_err());
    assert_eq!(intents_wnear(&env, &intents, &Signer::ed25519("bs-over").owner_id()).await?, DEPOSIT + NEAR);
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// The create path's outcomes on the 1.7.0 wasm under mainnet's kind (the CTO's outcome table for
// queue-contract): a failed batch, a caller short of gas, storage short, the callbacks from outside, and
// the legacy kind. Success and the ceiling are m2_platform_kind_create_fits_init_gas above.

/// Env with the hash flagged 1.6.0+ under mainnet's kind (the signed door needs the flag), the real
/// intents.near and a relayer.
async fn doors() -> anyhow::Result<(Env, Contract, Account)> {
    let env = Env::new().await?;
    flag_signed(&env, Some(PLATFORM_KIND)).await?;
    let intents = intents(&env).await?;
    let relayer = sub(&env.root, "relayer", 50 * NEAR).await?;
    Ok((env, intents, relayer))
}

/// The Env's hash flagged 1.6.0+ (`signed_code`) under `kind` (None: no `code_kind`, the legacy kind; factory 1.3.0
/// has no kinds), checked to have applied (factory 1.3.0 queued a code change behind its timelock; the harness's `new`
/// sets it to 0).
async fn flag_signed(env: &Env, kind: Option<CodeKindArg>) -> anyhow::Result<()> {
    let mut flag = json!({"code_hash": env.code_hash, "signed_code": true});
    if let Some(k) = kind {
        flag["code_kind"] = json!(k);
    }
    ok(admin(env, "set_code_hash", flag).await?)?;
    let cfg: Value = env.worker.view(env.factory.id(), "get_signed_config").await?.json()?;
    assert_eq!(cfg["signed_code"], json!(true), "{cfg}");
    Ok(())
}

/// The factory's allocation record for `acc` (`ga` ‖ account), if any: its `get_allocation` view (the factory's
/// whole state, with the 1.4.0 pages, is past the node's view_state limit, a prefix read too).
async fn alloc_record(env: &Env, acc: &AccountId) -> anyhow::Result<bool> {
    let v: Option<String> = env
        .worker
        .view(env.factory.id(), "get_allocation")
        .args_json(json!({ "account": acc }))
        .await?
        .json()?;
    Ok(v.is_some())
}

async fn intents_wnear(env: &Env, intents: &Contract, owner: &str) -> anyhow::Result<u128> {
    let v: String = env
        .worker
        .view(intents.id(), "mt_balance_of")
        .args_json(json!({"account_id": owner, "token_id": format!("nep141:{}", env.wrap.id())}))
        .await?
        .json()?;
    Ok(v.parse()?)
}

fn has_log(r: &ExecutionFinalResult, part: &str) -> bool {
    r.logs().iter().any(|l| l.contains(part))
}

/// A create whose batch failed: the outer call succeeds, `create_failed`, no account, no allocation
/// record, no config applied; the plain door refunds the whole deposit to the owner, the signed door
/// to the owner's intents balance.
async fn assert_refunded(
    env: &Env,
    intents: &Contract,
    case: &str,
    (r, acc, _): &(ExecutionFinalResult, AccountId, AccountId),
    signed_owner: Option<&str>,
) -> anyhow::Result<()> {
    assert!(r.is_success(), "{case}: outer call and callback succeed: {:?}", r.failures());
    assert!(!r.receipt_failures().is_empty(), "{case}: the batch failed");
    assert!(has_log(r, "\"create_failed\""), "{case}: {:?}", r.logs());
    assert!(!has_log(r, "\"allocation_paid\"") && !has_log(r, "\"config_allocated\""), "{case}");
    assert!(env.worker.view_account(acc).await.is_err(), "{case}: no account");
    assert!(!alloc_record(env, acc).await?, "{case}: the allocation record is cleared");
    match signed_owner {
        // the signed door's owner was funded deposit + 1 N inside intents
        Some(o) => {
            assert_eq!(intents_wnear(env, intents, o).await?, DEPOSIT + NEAR, "{case}: back in intents")
        }
        None => {
            let owner = r.outcome().executor_id.clone();
            let spent = 30 * NEAR - env.near_balance(&owner).await?;
            assert!(spent < NEAR / 100, "{case}: deposit refunded, only gas spent: {spent}");
        }
    }
    Ok(())
}

/// Outcome "receipt failure": the effective hash has no global code (the batch's UseGlobalContract
/// fails) under mainnet's kind, with the config at its ceiling and an automation key. Both doors: the
/// batch is atomic, everything is refunded, the factory gets its allocation back, and once the hash
/// is fixed the same owners create (their ids were freed).
#[tokio::test]
async fn outcome_receipt_failure_refunds_whole() -> anyhow::Result<()> {
    let (env, intents, relayer) = doors().await?;
    publish_a(&env).await?;
    let none = json!({"code_hash": "11111111111111111111111111111111", "signed_code": true, "code_kind": PLATFORM_KIND});
    ok(admin(&env, "set_code_hash", none).await?)?;
    let f0 = env.near_balance(env.factory.id()).await?;
    let ow = sub(&env.root, "rfplain", 30 * NEAR).await?;
    let c = create_from(&env, &ow, Keys::Auto, DEPOSIT, 300).await?;
    assert_refunded(&env, &intents, "plain", &c, None).await?;
    let c = create_signed(&env, &intents, &relayer, "rf-signed", Keys::Auto, DEPOSIT).await?;
    assert_refunded(&env, &intents, "signed", &c, Some(&Signer::ed25519("rf-signed").owner_id())).await?;
    let f1 = env.near_balance(env.factory.id()).await?;
    assert!(f1 + NEAR / 100 >= f0, "the factory's allocation came back: {f0} -> {f1}");
    // fixed: the same owners create (their ids were freed; the signed one with a new payload)
    let fixed = json!({"code_hash": env.code_hash, "signed_code": true, "code_kind": PLATFORM_KIND});
    ok(admin(&env, "set_code_hash", fixed).await?)?;
    for (r, acc, _) in [
        create_from(&env, &ow, Keys::Auto, DEPOSIT, 300).await?,
        create_signed(&env, &intents, &relayer, "rf-signed", Keys::Auto, DEPOSIT).await?,
    ] {
        let r = okr(r)?;
        assert!(has_log(&r, "\"config_allocated\""));
        let ps: Value = env.worker.view(&acc, "get_platform_state").await?.json()?;
        assert_eq!((&ps["allocated"], &ps["platform_paid"]), (&json!(true), &json!("0")));
    }
    Ok(())
}

/// Outcome "gas short", as a caller can cause it. `init` itself can't be put short on the real
/// factory: the batch attaches `init_gas`, computed from code constants (factory/src/lib.rs
/// `init_gas`), which m2_platform_kind_create_fits_init_gas bounds. A caller can attach too little:
/// the plain door at 60 TGas with an automation key (under `init_gas` alone, at BURN_INIT_PLATFORM 40
/// and 50) fails in `create_account` before any batch (no account, no `created` entry, no allocation
/// record, the deposit back) and a retry at 300 TGas creates; a signed payload whose `min_gas` is
/// under the floor is refused at `create_via_intents` (E_INTENT), the owner's intents funds untouched.
#[tokio::test]
async fn outcome_gas_short_refused_whole() -> anyhow::Result<()> {
    let (env, intents, relayer) = doors().await?;
    let (overlays, a_at) = publish_a(&env).await?;
    publish_fill(&env, &sections(&env, overlays), Some(&a_at), refusal, 199).await?;
    let ow = sub(&env.root, "gsplain", 30 * NEAR).await?;
    let b0 = env.near_balance(ow.id()).await?;
    let r = ow
        .call(env.factory.id(), "create_account")
        .args_json(json!({"device_public_keys": Keys::Auto.devices(), "automation": Keys::Auto.automation()}))
        .deposit(NearToken::from_yoctonear(DEPOSIT))
        .gas(Gas::from_tgas(60))
        .transact()
        .await?;
    assert!(format!("{:?}", r.failures()).contains("Exceeded the prepaid gas"), "{:?}", r.failures());
    let acc = env.account_for(ow.id()).await?;
    assert!(env.worker.view_account(&acc).await.is_err() && !alloc_record(&env, &acc).await?);
    let spent = b0 - env.near_balance(ow.id()).await?;
    assert!(spent < NEAR / 100, "deposit back, only gas spent: {spent}");
    let r = okr(create_from(&env, &ow, Keys::Auto, DEPOSIT, 300).await?.0)?;
    assert!(has_log(&r, "\"config_allocated\""), "the retry creates: {:?}", r.logs());

    let cfg: Value = env.worker.view(env.factory.id(), "get_signed_config").await?.json()?;
    let floor: u64 = cfg["min_auth_gas"].as_str().unwrap().parse()?;
    let (r, acc, _) =
        create_signed_gas(&env, &intents, &relayer, "gs-signed", Keys::Auto, DEPOSIT, Some(floor - 1), None)
            .await?;
    fails_with(&r, "E_INTENT");
    assert!(env.worker.view_account(&acc).await.is_err());
    assert_eq!(
        intents_wnear(&env, &intents, &Signer::ed25519("gs-signed").owner_id()).await?,
        DEPOSIT + NEAR
    );
    Ok(())
}

/// Outcome "storage short": under mainnet's kind `min_funding` has no DCL part (0.2 N); one yocto
/// under it is refused at the door (plain: E_MIN_FUNDING; signed: E_INTENT before intents is
/// touched), exactly it creates with the config at its ceiling. A factory below its allocation floor
/// creates the account with no allocation (`allocation_deferred`), nothing failed.
#[tokio::test]
async fn outcome_storage_short() -> anyhow::Result<()> {
    let (env, intents, relayer) = doors().await?;
    publish_a(&env).await?;
    let min: String = env.worker.view(env.factory.id(), "min_funding").await?.json()?;
    let min: u128 = min.parse()?;
    assert_eq!(min, NEAR / 5, "no DCL part under the platform kind");
    let (r, acc, _) = create_plain(&env, "ssshort", Keys::None, min - 1).await?;
    fails_with(&r, "E_MIN_FUNDING");
    assert!(env.worker.view_account(&acc).await.is_err());
    let (r, _, _) = create_signed(&env, &intents, &relayer, "ss-signed", Keys::None, min - 1).await?;
    fails_with(&r, "E_INTENT");
    let (r, acc, _) = create_plain(&env, "ssexact", Keys::None, min).await?;
    let r = okr(r)?;
    assert!(has_log(&r, "\"config_allocated\""), "{:?}", r.logs());
    let ps: Value = env.worker.view(&acc, "get_platform_state").await?.json()?;
    assert_eq!(ps["allocated"], true);
    // UNR-D-01 (2A): factory treasury no longer subsidizes allocation, so even when factory balance is
    // below its old floor (`0.5 N` above storage), accounts still create and self-allocate from DEPOSIT.
    let f = env.worker.view_account(env.factory.id()).await?;
    let low = f.storage_usage as u128 * 10u128.pow(19) + NEAR / 2;
    let p = near_workspaces::types::AccountDetailsPatch::from(f).balance(NearToken::from_yoctonear(low));
    env.worker.patch(env.factory.id()).account(p).transact().await?;
    let (r, acc, _) = create_plain(&env, "ssfloor", Keys::None, DEPOSIT).await?;
    let r = okr(r)?;
    assert!(has_log(&r, "\"config_allocated\"") && !has_log(&r, "\"allocation_deferred\""), "{:?}", r.logs());
    assert!(!alloc_record(&env, &acc).await?);
    let ps: Value = env.worker.view(&acc, "get_platform_state").await?.json()?;
    assert_eq!((&ps["allocated"], &ps["platform_paid"]), (&json!(true), &json!("0")));
    Ok(())
}

/// Outcome "late or duplicated callback": `on_init_registered` (the account's) and `on_create` (the
/// factory's) are private: a stranger's or the owner's call is refused and changes nothing. (The
/// signed door's `on_auth` from anyone but intents.near: factory_v13.rs `signed_create_negatives`.)
#[tokio::test]
async fn outcome_callbacks_refused_from_outside() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("cbowner", 2 * NEAR, (NEAR, NEAR)).await?;
    let before: Value = env.worker.view(&u.account, "get_init_registration").await?.json()?;
    assert_eq!(before, json!([{"target": env.wrap.id(), "ok": true}]));
    let stranger = sub(&env.root, "stranger", 5 * NEAR).await?;
    for who in [&stranger, &u.owner] {
        let r = who
            .call(&u.account, "on_init_registered")
            .args_json(json!({"targets": [env.wrap.id()]}))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?;
        assert!(r.is_failure() && format!("{:?}", r.failures()).contains("is private"), "{:?}", r.failures());
        let r = who
            .call(env.factory.id(), "on_create")
            .args_json(json!({"owner": who.id(), "account": u.account, "deposit": NEAR.to_string()}))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?;
        assert!(r.is_failure() && format!("{:?}", r.failures()).contains("is private"), "{:?}", r.failures());
    }
    let after: Value = env.worker.view(&u.account, "get_init_registration").await?.json()?;
    assert_eq!(after, before);
    fails_with(
        &u.owner
            .call(env.factory.id(), "create_account")
            .args_json(json!({"device_public_key": SecretKey::from_random(KeyType::ED25519).public_key()}))
            .deposit(NearToken::from_near(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?,
        "E_EXISTS",
    );
    Ok(())
}

/// Outcome "1.6.0 state": (a) the 1.7.0 hash set with no kind (what a 1.3.0-style `set_code_hash`
/// call leaves) creates a 1.6.0-kind account: no config, no allocation, nothing sent to the DCL, no
/// failed receipt; (b) 1.6.0 code (the pinned fixture) keeps the legacy kind under Env, and its init's
/// one DCL receipt is the only failure (the DCL 2.4.x refusal, C70-01), which `Env::created` allows
/// on that code alone (m5).
#[tokio::test]
async fn outcome_legacy_kind() -> anyhow::Result<()> {
    let env = Env::new().await?;
    ok(admin(&env, "set_code_hash", json!({"code_hash": env.code_hash})).await?)?;
    let kind: Value = env.worker.view(env.factory.id(), "get_code_kind").await?.json()?;
    assert_eq!(kind, json!({"platform": false, "lazy": false}));
    let (r, acc, _) = create_plain(&env, "lk170", Keys::Auto, DEPOSIT).await?;
    let r = okr(r)?;
    assert!(!has_log(&r, "\"config_allocated\"") && !alloc_record(&env, &acc).await?);
    assert!(!r.receipt_outcomes().iter().any(|o| o.executor_id == *env.dcl.id()), "nothing sent to the DCL");
    let ps: Value = env.worker.view(&acc, "get_platform_state").await?.json()?;
    assert_eq!(ps["allocated"], false);

    let env = Env::new_with(Some(out("trading_account_v1_6_0")), None).await?;
    assert!(env.legacy_code);
    let kind: Value = env.worker.view(env.factory.id(), "get_code_kind").await?.json()?;
    assert_eq!(kind, json!({"platform": false, "lazy": false}), "Env leaves 1.6.0 code legacy-kind");
    let (r, acc, _) = create_plain(&env, "lk160", Keys::None, DEPOSIT).await?;
    let failed: Vec<AccountId> = r.receipt_failures().iter().map(|o| o.executor_id.clone()).collect();
    assert_eq!(failed, vec![env.dcl.id().clone()], "1.6.0's init: its one DCL receipt");
    env.created(r)?;
    assert!(env.worker.view_account(&acc).await.is_ok());
    Ok(())
}

// ------------------------------------------------------------------------------------------------
// What the clients send on each create door, read from their source (lib.rs `client_const`), checked against the
// least gas that creates on every factory and account code a create can meet as the releases go (queue-contract WP5b
// W6): mainnet's code today, the 1.7.0 factory over 1.6.0 code, and 1.7.0 at the heaviest init read it can publish.

/// The terminal's plain-door `create_account` gas, TGas (packages/trade/src/onboarding.ts CREATE_ACCOUNT_TGAS).
fn terminal_tgas() -> u64 {
    client_const("packages/trade/src/onboarding.ts", "CREATE_ACCOUNT_TGAS") as u64
}

/// The signed door's `auth_call.min_gas` every client signs, gas (packages/owner-payload/src/body.ts CREATE_MIN_GAS).
fn signed_min_gas() -> u64 {
    client_const("packages/owner-payload/src/body.ts", "CREATE_MIN_GAS") as u64
}

/// The gas the engine relays `create_via_intents` with, TGas (services/engine/src/owner/relay-call.ts GAS_CREATE).
fn relay_create_tgas() -> u64 {
    (client_const("services/engine/src/owner/relay-call.ts", "GAS_CREATE") / TGAS as u128) as u64
}

/// mainnet trade.unrlzd.near = factory 1.3.0 (deploy/contracts/mainnet.expected.json `factory_code_hash`).
const FACTORY_130_HASH: &str = "4Ui31XRhDrQQafyETqbhcbxTPkCdx6e4UT7ntrSpaMnC";
/// mainnet's account code, trading-account 1.6.0 (mainnet.expected.json `account_code_hash`), the tests/fixtures copy.
const TA_160_HASH: &str = "53kXHafSbLaYp8ZNbmgwDnWXrz8DtrpEvvQAHzNmY6Fu";

/// The factory and account code a client's create meets, in release order. `Live`: mainnet today, trade.unrlzd.near's
/// code as deployed (`mainnet_code`, pinned to factory 1.3.0) over account code 1.6.0; the terminal, signer, wallet and
/// engine ship their constants against it before any 1.7.0 contract is live. `Legacy`: this build's factory over 1.6.0
/// under the legacy kind (the factory upgraded, the code not yet switched). `V170`: this build's factory and account
/// code under mainnet's platform kind.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pair {
    Live,
    Legacy,
    V170,
}

/// `pair`'s Env (`ta`: the V170 account wasm, None for this build) with its hash flagged signed, mainnet's
/// intents.near as deployed now (`mainnet_code`, its hash in tests/.cache/ran.log) and 500 N more wNEAR for the probes'
/// funding, and a relayer.
async fn pair(p: Pair, ta: Option<Vec<u8>>) -> anyhow::Result<(Env, Contract, Account)> {
    let ta160 = || {
        let code =
            std::fs::read(format!("{}/fixtures/trading_account_v1_6_0.wasm", env!("CARGO_MANIFEST_DIR")))
                .expect("tests/fixtures/trading_account_v1_6_0.wasm");
        assert_eq!(code_hash(&code), TA_160_HASH, "not mainnet's account code 1.6.0");
        code
    };
    let env = match p {
        Pair::Live => {
            let factory = mainnet_code("trade.unrlzd.near").await?;
            assert_eq!(code_hash(&factory), FACTORY_130_HASH, "not the pinned mainnet factory 1.3.0");
            Env::new_with(Some(ta160()), Some(factory)).await?
        }
        Pair::Legacy => Env::new_with(Some(ta160()), None).await?,
        Pair::V170 => Env::new_with(ta, None).await?,
    };
    assert_eq!(env.legacy_code, p != Pair::V170);
    flag_signed(&env, (p == Pair::V170).then_some(PLATFORM_KIND)).await?;
    let intents = intents_with(&env, &mainnet_code("intents.near").await?).await?;
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(500))
        .transact()
        .await?)?;
    let relayer = sub(&env.root, "relayer", 50 * NEAR).await?;
    Ok((env, intents, relayer))
}

/// The least of `lo..=hi` (the caller's unit) at which `lands` holds, by binary search; None when `lands(hi)` is
/// false. `lands(lo)` must be false. `lands(n, x)` gets a fresh probe number `n` each call.
async fn least<F: AsyncFnMut(u32, u64) -> anyhow::Result<bool>>(
    what: &str,
    (mut lo, mut hi): (u64, u64),
    mut lands: F,
) -> anyhow::Result<Option<u64>> {
    let mut n = 0;
    assert!(!lands(n, lo).await?, "{what}: lands already at {lo}, the search's floor");
    n += 1;
    if !lands(n, hi).await? {
        return Ok(None);
    }
    while hi - lo > 1 {
        n += 1;
        let mid = (lo + hi) / 2;
        if lands(n, mid).await? {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Ok(Some(hi))
}

/// One plain-door create by a fresh owner `name` at `tgas`: true when it lands (1.7.0: no failed receipt, `init`
/// allocated; 1.6.0: as `Env::created` allows); otherwise it must have failed for prepaid gas, leaving no account.
async fn plain_lands(env: &Env, name: &str, keys: Keys, tgas: u64) -> anyhow::Result<bool> {
    let ow = sub(&env.root, name, 30 * NEAR).await?;
    let (r, acc, _) = create_from(env, &ow, keys, DEPOSIT, tgas).await?;
    if r.is_success() && env.worker.view_account(&acc).await.is_ok() {
        if env.legacy_code {
            env.created(r)?;
        } else {
            assert!(r.receipt_failures().is_empty(), "{name} at {tgas}: {:?}", r.receipt_failures());
            let ps: Value = env.worker.view(&acc, "get_platform_state").await?.json()?;
            assert!(has_log(&r, "\"config_allocated\"") && ps["allocated"] == true, "{name} at {tgas}: {ps}");
        }
        return Ok(true);
    }
    assert!(
        format!("{:?}", r.failures()).contains("Exceeded the prepaid gas"),
        "{name} at {tgas}: {:?}",
        r.failures()
    );
    assert!(
        env.worker.view_account(&acc).await.is_err(),
        "{name} at {tgas}: a failed create left an account"
    );
    Ok(false)
}

/// The terminal's plain door (a NEAR-wallet owner: packages/trade onboarding.ts `buildCreateAccountTx` at
/// CREATE_ACCOUNT_TGAS, read from its source; lib.rs CREATE_GAS must equal it). On 1.7.0 (mainnet's platform kind) at
/// the heaviest init reads the factory can publish: G4's two worsts (`publish_worst`: R full, N_INIT, the 28 largest
/// overlay entries at P or 56 secp256k1 relayer additions) and config B, each with no key, the terminal's 24/7 key and
/// the ceiling's keys (4 device keys, caps, a 16-lane gas key with a weekly limit), on this build and on it padded to
/// the 2.0 MB gate (lib.rs `padded`); on mainnet's factory today and on this factory over 1.6.0 (no config, no gas key:
/// no key and the 24/7 key). The least gas that creates is searched at 1 TGas for every row and the table printed; the
/// terminal's gas must be at least each row's need x 1.1. Red at 150 (BURN 90): 142-154; at 170 (cd8bbde6e, BURN 95): 147-159.
#[tokio::test]
async fn terminal_plain_door_gas() -> anyhow::Result<()> {
    let sent = terminal_tgas();
    let built = out("trading_account");
    let mut rows: Vec<(String, Option<u64>)> = vec![];
    for (w, wasm) in [built.clone(), padded(built, WASM_MAX_BYTES as usize)].into_iter().enumerate() {
        let len = wasm.len();
        for (s, shape) in ["relayer", "overlay", "config B"].into_iter().enumerate() {
            let (env, _, _) = pair(Pair::V170, Some(wasm.clone())).await?;
            if shape == "config B" {
                let (overlays, a_at) = publish_a(&env).await?;
                publish_fill(&env, &sections(&env, overlays), Some(&a_at), refusal, 199).await?;
            } else {
                publish_worst(&env, shape).await?;
            }
            for keys in [Keys::None, Keys::Auto, Keys::Ceiling] {
                let tag = format!("tg{w}{s}{}", keys as u8);
                let what = format!("1.7.0 {len} B | {shape} | {keys:?}");
                let need = least(&what, (30, 300), async |n, tgas| {
                    plain_lands(&env, &format!("{tag}-{n:02}"), keys, tgas).await
                })
                .await?;
                println!("NEED plain door {what}: {need:?} TGas (terminal sends {sent})");
                rows.push((what, need));
            }
        }
    }
    for p in [Pair::Legacy, Pair::Live] {
        let (env, _, _) = pair(p, None).await?;
        let len = out_len(&env).await?;
        for keys in [Keys::None, Keys::Auto] {
            let tag = format!("tl{}", keys as u8);
            let what = format!("{p:?} {len} B | none | {keys:?}");
            let need = least(&what, (30, 300), async |n, tgas| {
                plain_lands(&env, &format!("{tag}-{n:02}"), keys, tgas).await
            })
            .await?;
            println!("NEED plain door {what}: {need:?} TGas (terminal sends {sent})");
            rows.push((what, need));
        }
    }
    println!("TABLE plain door: factory + code, wasm B | init read | keys | least TGas | x 1.1 | terminal");
    for (what, need) in &rows {
        println!("TABLE {what} | {need:?} | {:.1} | {sent}", need.unwrap_or(0) as f64 * 1.1);
    }
    assert_eq!(CREATE_GAS.as_tgas(), sent, "lib.rs CREATE_GAS must be the terminal's CREATE_ACCOUNT_TGAS");
    let short: Vec<_> = rows.iter().filter(|r| r.1.is_none_or(|n| n as f64 * 1.1 > sent as f64)).collect();
    assert!(short.is_empty(), "the terminal's {sent} TGas is under need x 1.1: {short:?}");
    // the constant is its rule's own number (CTO 25 Nov 02:40Z: never carried over): the worst need x 1.1, rounded up
    // to the next 5 TGas, so a re-measure that moves the worst either way moves CREATE_ACCOUNT_TGAS with it
    let worst = rows.iter().filter_map(|r| r.1).max().unwrap_or(0);
    let rule = (worst * 11).div_ceil(50) * 5;
    assert_eq!(
        sent, rule,
        "CREATE_ACCOUNT_TGAS {sent} is not its rule's {rule} (worst {worst} x 1.1, up to 5)"
    );
    Ok(())
}

/// The size of the account code `env` published (its global contract), bytes.
async fn out_len(env: &Env) -> anyhow::Result<usize> {
    let code = if env.legacy_code {
        std::fs::read(format!("{}/fixtures/trading_account_v1_6_0.wasm", env!("CARGO_MANIFEST_DIR")))?
    } else {
        out("trading_account")
    };
    Ok(code.len())
}

/// Whether the factory's `check_create` (`create_via_intents`' checks as a view: the MIN_AUTH_GAS floor and, from 1.4.0,
/// `auth_gas(kind, dexes, automation)`) accepts a creation signed by a fresh ed25519 `name` with `keys` at `min_gas`
/// (gas); a refusal must be the min_gas one, E_INTENT.
async fn signed_accepts(
    env: &Env,
    intents: &Contract,
    name: &str,
    keys: Keys,
    min_gas: u64,
) -> anyhow::Result<bool> {
    let s = Signer::ed25519(name);
    let mp = signed_create(env, intents, (&s, Standard::Nep413, name), (keys, DEPOSIT, Some(min_gas), None))
        .await?;
    match env.worker.view(env.factory.id(), "check_create").args_json(json!({"signed": mp})).await {
        Ok(_) => Ok(true),
        Err(e) => {
            let e = format!("{e:?}");
            assert!(e.contains("E_INTENT"), "{name} at {min_gas}: {e}");
            Ok(false)
        }
    }
}

/// One signed-door create by a fresh `signer(name)` at `min_gas` and `relay` TGas: true when the account exists after,
/// with `account_created` (the account's own receipts may fail only as `Env::created` allows: 1.6.0's DCL
/// registration); otherwise no account, refused for gas: prepaid gas exceeded (intents.near can't attach `min_gas`, or a
/// receipt ran out), `on_auth`'s own gas check (`create_refunded` "gas", 1.4.0+), or E_INTENT (`min_gas` under the
/// factory's floor).
/// The worst `on_auth` burn `signed_lands` saw on a landed create since `terminal_signed_door_gas` last read it, gas.
static ON_AUTH_BURN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

async fn signed_lands(
    (env, intents, relayer): (&Env, &Contract, &Account),
    (s, standard, name): (Signer, Standard, &str),
    keys: Keys,
    min_gas: u64,
    relay: u64,
) -> anyhow::Result<bool> {
    let c = (keys, DEPOSIT, Some(min_gas), None);
    let (r, acc, _) = create_signed_as(env, intents, relayer, (&s, standard, name), c, relay).await?;
    if env.worker.view_account(&acc).await.is_ok() {
        assert!(has_log(&r, "\"account_created\""), "{name} at {relay}: {:?}", r.logs());
        // `on_auth`'s own burn: the factory receipt intents.near calls (create_via_intents -> intents.near -> on_auth)
        let outs = r.receipt_outcomes();
        if let Some(i) = outs.iter().position(|o| &o.executor_id == intents.id()) {
            if let Some(o) = outs[i + 1..].iter().find(|o| &o.executor_id == env.factory.id()) {
                ON_AUTH_BURN.fetch_max(o.gas_burnt.as_gas(), std::sync::atomic::Ordering::Relaxed);
            }
        }
        env.created(r)?;
        return Ok(true);
    }
    let why = format!("{:?} {:?}", r.failures(), r.logs());
    assert!(
        why.contains("Exceeded the prepaid gas")
            || why.contains("\"reason\":\"gas\"")
            || why.contains("E_INTENT"),
        "{name} at {relay} TGas: no account, not for gas: {why}"
    );
    Ok(false)
}

/// The signed door (passkey, EVM and intents owners: packages/owner-payload `createIntentPayload`, which the secure
/// signer and the wallet bridge sign, relayed by the engine) at the `auth_call.min_gas` the clients sign (body.ts
/// CREATE_MIN_GAS) and the gas the engine attaches to `create_via_intents` (relay-call.ts GAS_CREATE), both read from
/// their source, on each `Pair` (V170 on the 2.0 MB wasm at G4's overlay worst), with mainnet's intents.near as
/// deployed. (1) The factory's floor for every code kind, with no key and with the 24/7 key, measured with its
/// `check_create` view (the least `min_gas` it accepts, 0.001 TGas steps): 1.7.0's platform kind and the lazy one, the
/// legacy kind on 1.6.0 code, and mainnet's factory (MIN_AUTH_GAS 200 TGas, no kinds); the clients' `min_gas` must be
/// at least each, and 1.7.0's `get_signed_config.min_auth_gas` is its 24/7-key floor. (2) The least relay gas (1 TGas)
/// at which a create lands, for P-256 WebAuthn (the costliest arm: intents.near and the factory verify it in wasm) and
/// NEP-413 ed25519, with each key set the pair honours (no key, the 24/7 key; V170 also the ceiling's); each need x
/// 1.1 must fit GAS_CREATE. Both tables print before any assert. Red with CREATE_MIN_GAS at 200 TGas (ef91f3068): under
/// 1.7.0's floors (the factory refuses it, E_INTENT).
#[tokio::test]
async fn terminal_signed_door_gas() -> anyhow::Result<()> {
    let (min_gas, relay) = (signed_min_gas(), relay_create_tgas());
    const MILLI: u64 = TGAS / 1000;
    let lazy = CodeKindArg { platform: true, lazy: true };
    let mut floors: Vec<(String, Option<u64>)> = vec![];
    let mut needs: Vec<(String, Option<u64>)> = vec![];
    for p in [Pair::V170, Pair::Legacy, Pair::Live] {
        let ta = (p == Pair::V170).then(|| padded(out("trading_account"), WASM_MAX_BYTES as usize));
        let (env, intents, relayer) = pair(p, ta).await?;
        let kinds = match p {
            Pair::V170 => vec![("platform lazy", Some(lazy)), ("platform", Some(PLATFORM_KIND))],
            Pair::Legacy => vec![("legacy", None)],
            Pair::Live => vec![("none (1.3.0)", None)],
        };
        for (ki, (kind_name, kind)) in kinds.into_iter().enumerate() {
            if let Some(k) = kind {
                flag_signed(&env, Some(k)).await?;
            }
            let view: Value = env.worker.view(env.factory.id(), "get_signed_config").await?.json()?;
            for keys in [Keys::None, Keys::Auto] {
                let what = format!("{p:?} | {kind_name} | {keys:?}");
                let tag = format!("f{ki}{}", keys as u8);
                let floor = least(&what, (0, 300_000), async |n, milli| {
                    signed_accepts(&env, &intents, &format!("{tag}-{n:02}"), keys, milli * MILLI).await
                })
                .await?;
                println!(
                    "FLOOR {what}: {floor:?} milli-TGas (view min_auth_gas {}, clients sign {min_gas})",
                    view["min_auth_gas"]
                );
                if keys == Keys::Auto && p != Pair::Live {
                    let v: u64 = view["min_auth_gas"].as_str().unwrap().parse()?;
                    assert_eq!(
                        floor,
                        Some(v.div_ceil(MILLI)),
                        "{what}: the view's min_auth_gas is the 24/7-key floor"
                    );
                }
                floors.push((what, floor));
            }
        }
        if p == Pair::V170 {
            publish_worst(&env, "overlay").await?;
        }
        let all = if p == Pair::V170 {
            vec![Keys::None, Keys::Auto, Keys::Ceiling]
        } else {
            vec![Keys::None, Keys::Auto]
        };
        let doors = (&env, &intents, &relayer);
        for keys in all {
            for p256 in [true, false] {
                let std = if p256 { Standard::WebAuthn } else { Standard::Nep413 };
                let what = format!("{p:?} | {std:?} | {keys:?}");
                let tag = format!("s{}{}", keys as u8, p256 as u8);
                let need = least(&what, (min_gas / TGAS, 500), async |n, tgas| {
                    let name = format!("{tag}-{n:02}");
                    let s = if p256 { Signer::p256(&name) } else { Signer::ed25519(&name) };
                    signed_lands(doors, (s, std, &name), keys, min_gas, tgas).await
                })
                .await?;
                println!(
                    "NEED signed relay {what}: {need:?} TGas at min_gas {min_gas} (engine relays {relay})"
                );
                needs.push((what, need));
            }
        }
        // factory lib.rs GAS_ON_AUTH_OWN (1.4.0 and up) covers this burn; a print, no bar (CTO 25 Nov 10:59Z)
        let burn = ON_AUTH_BURN.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 1e12;
        println!("ON_AUTH burn {p:?}: worst {burn:.3} TGas over the landed creates above");
    }
    println!("TABLE signed floor: pair | kind | keys | least min_gas accepted, milli-TGas | clients sign");
    for (what, floor) in &floors {
        println!("TABLE floor {what} | {floor:?} | {}", min_gas / MILLI);
    }
    println!("TABLE signed relay: pair | standard | keys | least relay TGas | x 1.1 | GAS_CREATE");
    for (what, need) in &needs {
        println!("TABLE relay {what} | {need:?} | {:.1} | {relay}", need.unwrap_or(0) as f64 * 1.1);
    }
    let low: Vec<_> = floors.iter().filter(|f| f.1.is_none_or(|m| m * MILLI > min_gas)).collect();
    assert!(low.is_empty(), "the clients' min_gas {min_gas} is under the factory's floor: {low:?}");
    let short: Vec<_> = needs.iter().filter(|r| r.1.is_none_or(|n| n as f64 * 1.1 > relay as f64)).collect();
    assert!(short.is_empty(), "GAS_CREATE {relay} TGas is under need x 1.1: {short:?}");
    Ok(())
}
