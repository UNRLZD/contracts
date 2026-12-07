//! TA 1.7.0 WP6, P-01 (docs/money-flows/venue-storage-top-up.md §4; plan §2.4 P-01, §5.3, §6.3) on the LIVE
//! Plach code: dex.intear.near's mainnet wasm (read once with `view_code`, cached in tests/.cache, its hash pinned
//! below), installed at dex.intear.near in the sandbox and allowlisted as a Plach entry, as
//! scripts/ops/plach-storage-topup-sim.mts runs it (docs/money-flows/plach-storage-topup.md §7.2).
//!
//!   cargo test --test v170_venue_storage -- --nocapture                        # this build (contracts/out/)
//!   NT_ACCOUNT_WASM=<1.6.0 or the parent wasm> cargo test --test v170_venue_storage   # red
use integration_tests::*;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, Contract};
use serde_json::{json, Value};

const PLACH: &str = "dex.intear.near";
/// The Plach code the byte formula and the deposit rules were read on (external-facts.md E1), and the last block it
/// ran at (archival view_account: `5Yvcfm3c…` at 223,602,374, `CLBEw7mN…` at 223,602,375).
const PLACH_CODE: &str = "5Yvcfm3cH7V83bcHdxyx4U1cGP7LUJCRoGxyL7JH8rio";
const PLACH_CODE_LAST_BLOCK: u64 = 223_602_374;
/// Live codes after `PLACH_CODE` whose storage code is read unchanged. They can't run in this sandbox (near-sandbox
/// 0.3.16): `CLBEw7mN…` imports 13 host functions newer than its protocol (state_init, yield_with_id, p256 and
/// ml-dsa verify, sha3, promise_set_refund_to, signer_account_pk; Link Error at `new`), so the suite runs
/// `PLACH_CODE`'s bytes. `CLBEw7mN…`: storage_management.rs changed one import and one comment (INTEARnear/dex
/// beb64c65 -> 624482e0), and our payer's 3 deposits on it used 111 B = 77 + |a| each
/// (docs/audit/plach-redeploy-2026-11-08.md §2, §3). The re-measure is done for the two after it: `CYv9pUy9…`
/// (cdf7a032) and `QMbpzvjp…` (8015a971) keep storage_management.rs and asset_deposit.rs byte-identical to
/// 624482e0 and the same 63 host imports (so the same Link Error), and the registrations read on each (3 on
/// `QMbpzvjp…`) match 77/69/143/147 + |a| + |t| to the byte (docs/audit/plach-redeploy-2026-11-13.md §3,
/// docs/audit/plach-redeploy-2026-11-18.md §3). `GB88xVGT…` (INTEARnear/dex 83ef74ce5, live since 23 Nov): its
/// storage code is untouched (asset_deposit.rs and storage_management.rs as on `H9kEDUCc…`, whose one storage-path
/// change was the optional discount on the Advanced deposit, storage_management.rs untouched;
/// docs/audit/plach-redeploy-2026-11-21.md §5 item 2, docs/audit/plach-redeploy-2026-11-23.md §2, §5 item 4). No
/// registration on `GB88xVGT…` has been read against the byte formula yet (that record §6).
const PLACH_SAME_STORAGE: [&str; 4] = [
    "CLBEw7mNh3vZTiqfscoFTbPfJbQkMtJxyApRJC7yVver",
    "CYv9pUy9hVW81uBP2PW1QgW4tDpHEKXteuPFNvTbEcpN",
    "QMbpzvjpnBMaymC8NEiABhXTXNZ8QwAUQjERiZjvvVq",
    "GB88xVGTgfvevebU7AKGWA4yEZecmGk6dHMzRG7xord",
];
const ARCHIVAL: &str = "https://archival-rpc.mainnet.fastnear.com";
const BYTE: u128 = 10_000_000_000_000_000_000;
const OP_MAX: u128 = NEAR / 80;
/// venue_storage.rs `BURN_VS_CB` (TGas): `on_venue_storage`'s own burn, loading excluded.
const BURN_VS_CB: f64 = 8.0;
/// Tokens a seeder holds on Plach first (as on mainnet, where a token's pool holds it), 12 characters each.
const TOKENS: [&str; 6] =
    ["a1.test.near", "a2.test.near", "a3.test.near", "a4.test.near", "a5.test.near", "a6.test.near"];

fn wasm() -> Option<Vec<u8>> {
    std::env::var("NT_ACCOUNT_WASM").ok().map(|p| std::fs::read(p).expect("NT_ACCOUNT_WASM"))
}

fn events(r: &ExecutionFinalResult, name: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == name)
        .map(|v| v["data"].clone())
        .collect()
}

/// The TGas burnt by the receipt that logged `event`, less contract loading at this build's size.
fn own_burn(r: &ExecutionFinalResult, event: &str) -> f64 {
    let tag = format!("\"event\":\"{event}\"");
    let o =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains(&tag))).cloned().expect(event);
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm").into());
    let size = std::fs::metadata(path).unwrap().len();
    (o.gas_burnt.as_gas() as f64 - (35_445_963 + 1_089_295 * size) as f64) / 1e12
}

/// `PLACH_CODE`'s bytes, read at `PLACH_CODE_LAST_BLOCK` on archival RPC once and kept in .cache.
async fn measured_code() -> anyhow::Result<Vec<u8>> {
    let path = format!("{}/.cache/{PLACH}@{PLACH_CODE_LAST_BLOCK}.wasm", env!("CARGO_MANIFEST_DIR"));
    if let Ok(b) = std::fs::read(&path) {
        if code_hash(&b) == PLACH_CODE {
            return Ok(b);
        }
    }
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "query", "params": {"request_type": "view_code",
        "block_id": PLACH_CODE_LAST_BLOCK, "account_id": PLACH}});
    let mut last = String::new();
    for attempt in 0..5u64 {
        match reqwest::Client::new().post(ARCHIVAL).json(&body).send().await {
            Ok(r) => {
                let v: Value = r.json().await.unwrap_or_default();
                if let Some(b64) = v["result"]["code_base64"].as_str() {
                    use base64::Engine;
                    let code = base64::engine::general_purpose::STANDARD.decode(b64)?;
                    std::fs::create_dir_all(format!("{}/.cache", env!("CARGO_MANIFEST_DIR")))?;
                    std::fs::write(&path, &code)?;
                    return Ok(code);
                }
                last = v.to_string();
            }
            Err(e) => last = e.to_string(),
        }
        tokio::time::sleep(std::time::Duration::from_millis(1500 * (attempt + 1))).await;
    }
    anyhow::bail!("{ARCHIVAL}: no code for {PLACH} at {PLACH_CODE_LAST_BLOCK}: {last}")
}

/// The sandbox with the measured Plach code at dex.intear.near (a second Plach entry of the factory's
/// allowlist), `new`-ed with `pauser` as its trusted deployer, and every token of `TOKENS` held there.
async fn setup() -> anyhow::Result<(Env, Contract, Account)> {
    let env = Env::new_with_dexes(wasm(), None, vec![json!({"id": PLACH, "kind": "Plach"})]).await?;
    let live = mainnet_code(PLACH).await?;
    let live_hash = code_hash(&live);
    assert!(
        live_hash == PLACH_CODE || PLACH_SAME_STORAGE.contains(&live_hash.as_str()),
        "Plach's code changed ({live_hash}): re-measure the byte formula first"
    );
    let code = if live_hash == PLACH_CODE { live } else { measured_code().await? };
    assert_eq!(code_hash(&code), PLACH_CODE);
    let plach = install_code(&env.worker, PLACH, &code).await?;
    // the account Plach's code lets pause (intear-dex-types CAN_PAUSE), as plach-storage-topup-sim.mts makes it
    let pid: near_workspaces::AccountId = "slimedragon.near".parse()?;
    let sk = near_workspaces::types::SecretKey::from_random(near_workspaces::types::KeyType::ED25519);
    env.worker
        .patch(&pid)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(20)))
        .access_key(sk.public_key(), near_workspaces::AccessKey::full_access())
        .transact()
        .await?;
    let pauser = Account::from_secret_key(pid, sk, &env.worker);
    ok(plach.call("new").args_json(json!({"trusted_code_deployer": pauser.id()})).transact().await?)?;
    ok(pauser
        .call(plach.id(), "storage_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_near(1))
        .transact()
        .await?)?;
    let mut ids = vec!["near".to_string()];
    ids.extend(TOKENS.iter().map(|t| format!("nep141:{t}")));
    ok(pauser
        .call(plach.id(), "register_assets")
        .args_json(json!({"asset_ids": ids}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    Ok((env, plach, pauser))
}

/// Plach's `storage_balance_of` for `id`: (total, available) in yocto, None = not registered.
async fn storage(env: &Env, id: &near_workspaces::AccountId) -> anyhow::Result<Option<(u128, u128)>> {
    let v: Value = env
        .worker
        .view(&PLACH.parse()?, "storage_balance_of")
        .args_json(json!({"account_id": id}))
        .await?
        .json()?;
    if v.is_null() {
        return Ok(None);
    }
    let n = |k: &str| v[k].as_str().unwrap().parse::<u128>().unwrap();
    Ok(Some((n("total"), n("available"))))
}

fn used(s: Option<(u128, u128)>) -> u128 {
    s.map_or(0, |(t, a)| (t - a) / BYTE)
}

fn top_up(amount: u128) -> Value {
    json!([{"VenueStorageDeposit": {"venue": PLACH, "amount": amount.to_string()}}])
}

fn register(ids: &[&str]) -> Value {
    json!([{"PlachRegisterAssets": {"dex": PLACH, "asset_ids": ids}}])
}

fn nep(t: &str) -> String {
    format!("nep141:{t}")
}

/// P-01 rows 1-3 and 41 (plan §6.3 "P-01: 3rd and 4th Plach tokens after a top-up"): a TA registered the 1.6.0
/// way (`StorageDeposit`, registration_only: 0.005 N = 500 B) can't fit even its first pair on the live code (F14),
/// and a second `StorageDeposit` is refunded in full. A `VenueStorageDeposit` adds to its storage (no
/// registration_only): the first pair, then a 3rd and a 4th token register. Each registration's bytes match the
/// formula of plach-storage-topup.md §1.1 to the byte (77 + |a| record, 69 + 3|a| first asset, 143 + |a| for
/// `near`, 147 + |a| + |t| a token). Red on 1.6.0: the op doesn't exist.
#[tokio::test]
async fn third_and_fourth_plach_tokens_after_top_up() -> anyhow::Result<()> {
    let (env, _plach, _) = setup().await?;
    let u = env.user("vs1", 5 * NEAR, (NEAR, 5 * NEAR)).await?;
    let la = u.account.as_str().len() as u128;
    let storage_dep =
        |amount: u128| json!([{"StorageDeposit": {"token": PLACH, "amount": amount.to_string()}}]);
    ok(env.exec(&u.device, &u.account, storage_dep(NEAR / 200), "s1", NEAR).await?)?;
    assert_eq!(
        storage(&env, &u.account).await?.map(|s| s.0),
        Some(NEAR / 200),
        "1.6.0's registration: 0.005 N"
    );
    assert_eq!(used(storage(&env, &u.account).await?), 77 + la);
    let t0 = nep(TOKENS[0]);
    let first = ["near", t0.as_str()];
    let r = env.exec(&u.device, &u.account, register(&first), "r1", NEAR).await?;
    assert!(r.is_success() && !r.receipt_failures().is_empty(), "F14: the first pair doesn't fit 500 B");
    assert_eq!(used(storage(&env, &u.account).await?), 77 + la, "nothing registered");
    ok(env.exec(&u.device, &u.account, storage_dep(OP_MAX), "s2", NEAR).await?)?;
    assert_eq!(
        storage(&env, &u.account).await?.map(|s| s.0),
        Some(NEAR / 200),
        "registration_only: refunded in full"
    );
    // the top-up
    let liquid0 = env.near_balance(&u.account).await?;
    let r = env.exec(&u.device, &u.account, top_up(OP_MAX), "v1", NEAR).await?;
    let r = okr(r)?;
    assert_eq!(
        events(&r, "venue_storage_deposit"),
        vec![json!({"venue": PLACH, "amount": OP_MAX.to_string()})]
    );
    assert!(events(&r, "venue_storage_returned").is_empty());
    assert_eq!(storage(&env, &u.account).await?.map(|s| s.0), Some(NEAR / 200 + OP_MAX), "kept whole");
    assert!(env.near_balance(&u.account).await? <= liquid0 - OP_MAX, "paid from the account");
    // the first pair, then the 3rd and 4th tokens
    let s0 = used(storage(&env, &u.account).await?);
    ok(env.exec(&u.device, &u.account, register(&first), "r2", NEAR).await?)?;
    let s1 = used(storage(&env, &u.account).await?);
    assert_eq!(s1 - s0, (69 + 3 * la) + (143 + la) + (147 + la + 12), "the first pair, to the byte");
    let mut prev = s1;
    for (i, t) in TOKENS[1..4].iter().enumerate() {
        let id = nep(t);
        ok(env.exec(&u.device, &u.account, register(&[id.as_str()]), &format!("t{i}"), NEAR).await?)?;
        let now = used(storage(&env, &u.account).await?);
        assert_eq!(now - prev, 147 + la + 12, "token {} ({t})", i + 2);
        prev = now;
    }
    println!(
        "P-01: account {} chars, used {prev} B of {} B after near + 4 tokens",
        la,
        (NEAR / 200 + OP_MAX) / BYTE
    );
    Ok(())
}

/// P-01 row 4: a never-registered account's first Plach step [VenueStorageDeposit, PlachRegisterAssets] in one
/// execute: one batch at Plach (the deposit registers the account and stays whole), the pair fits.
#[tokio::test]
async fn first_registration_by_top_up() -> anyhow::Result<()> {
    let (env, _plach, _) = setup().await?;
    let u = env.user("vs2", 5 * NEAR, (NEAR, 5 * NEAR)).await?;
    assert_eq!(storage(&env, &u.account).await?, None);
    let ops = json!([
        {"VenueStorageDeposit": {"venue": PLACH, "amount": OP_MAX.to_string()}},
        {"PlachRegisterAssets": {"dex": PLACH, "asset_ids": ["near", nep(TOKENS[0])]}}
    ]);
    ok(env.exec(&u.device, &u.account, ops, "f1", NEAR).await?)?;
    let la = u.account.as_str().len() as u128;
    assert_eq!(storage(&env, &u.account).await?.map(|s| s.0), Some(OP_MAX));
    assert_eq!(used(storage(&env, &u.account).await?), 436 + 6 * la + 12, "436 + 6|a| + |t|");
    Ok(())
}

/// P-01 row 30 (`on_venue_storage`): a top-up into a paused Plach fails, its deposit comes back, and the day's
/// spend gets it back (`venue_storage_returned`); the callback's own burn stays under `BURN_VS_CB`. Then P7
/// removed (the coordinator's real-time decision): no daily window, so five more 0.0125 N top-ups in a row all land
/// (the old window refused the fifth of the day), each bounded by the per-op value only.
#[tokio::test]
async fn failed_top_up_gives_back_and_no_daily_window() -> anyhow::Result<()> {
    let (env, plach, pauser) = setup().await?;
    let u = env.user("vs3", 5 * NEAR, (NEAR, 5 * NEAR)).await?;
    ok(env.exec(&u.device, &u.account, top_up(OP_MAX), "w1", NEAR).await?)?;
    let spent = env.day_spent(&u).await?;
    ok(pauser.call(plach.id(), "pause").deposit(NearToken::from_yoctonear(1)).transact().await?)?;
    let liquid0 = env.near_balance(&u.account).await?;
    // B2 (C70-42, CTO 26 Nov): at the worst state, 256 seen ids (the one execute below takes the expired slot)
    ceiling::seen_full(&env.worker, &u.account).await?;
    let r = env.exec(&u.device, &u.account, top_up(OP_MAX), "w2", NEAR).await?;
    assert!(r.is_success(), "the execute succeeds; the deposit's receipt fails");
    assert_eq!(r.receipt_failures().len(), 1, "only Plach's storage_deposit failed");
    assert_eq!(
        events(&r, "venue_storage_returned"),
        vec![json!({"venue": PLACH, "amount": OP_MAX.to_string()})]
    );
    let burn = own_burn(&r, "venue_storage_returned");
    println!("own burn (TGas, loading excluded): on_venue_storage {burn}");
    assert!(burn <= BURN_VS_CB, "raise venue_storage.rs BURN_VS_CB: {burn}");
    let short = ceiling::two_x_burn(
        "on_venue_storage (256 seen ids)",
        burn,
        ("venue_storage.rs", "pub(crate)", "BURN_VS_CB"),
    );
    assert!(short.is_none(), "short of the 2x rule: {short:?}");
    ceiling::seen_clear(&env.worker, &u.account).await?;
    assert_eq!(env.day_spent(&u).await?, spent, "the day's spend back");
    // the deposit (0.0125 N) came back: the account lost less than it (the execute's gas, including NEP-536's
    // refund penalty on its unused prepay); a kept deposit would cost at least the deposit itself
    let lost = liquid0 - env.near_balance(&u.account).await?;
    println!("failed top-up: the account lost {lost} yocto (gas), the deposit {OP_MAX} came back");
    assert!(lost < OP_MAX, "the deposit came back (gas only): {lost}");
    ok(pauser.call(plach.id(), "unpause").deposit(NearToken::from_yoctonear(1)).transact().await?)?;
    // read once Plach is unpaused (its views may refuse while paused): only the first top-up is there
    assert_eq!(storage(&env, &u.account).await?.map(|s| s.0), Some(OP_MAX), "the failed one bought nothing");
    for i in 0..5 {
        ok(env.exec(&u.device, &u.account, top_up(OP_MAX), &format!("w{}", 3 + i), NEAR).await?)?;
    }
    assert_eq!(storage(&env, &u.account).await?.map(|s| s.0), Some(6 * OP_MAX), "every one landed whole");
    let before = storage(&env, &u.account).await?;
    let r = env.exec(&u.device, &u.account, top_up(OP_MAX + 10_000_000_000_000_000_000), "w9", NEAR).await?;
    fails_with(&r, "E_BAD_OP");
    assert_eq!(storage(&env, &u.account).await?, before, "the per-op value: nothing sent");
    Ok(())
}

/// P-02 (plan §6.3 "an unpinned program and u32::MAX", red first): every Plach swap names a program of the entry's
/// `programs` (the compiled seed `slimedragon.near/xyk`) with a message of its kind (xyk: one pool below u32::MAX);
/// anything else is refused at the execute, before anything moves. Red on 1.6.0 (and the parent): `dex_id` and
/// `message` were never read, so these executes ran.
#[tokio::test]
async fn p02_unpinned_program_and_last_pool_refused() -> anyhow::Result<()> {
    let env = Env::new_with_dexes(wasm(), None, vec![]).await?;
    let u = env.user("pin", 3 * NEAR, (NEAR, 5 * NEAR)).await?;
    let buy = |program: &str, message: &str| {
        let msg = json!({"operations": [
            {"SwapSimple": {"dex_id": program, "message": message, "asset_in": "near",
                "asset_out": format!("nep141:{}", env.meme.id()), "amount": {"Amount": {"ExactIn": (NEAR / 100).to_string()}}, "constraint": "1"}},
            {"Withdraw": {"asset_id": format!("nep141:{}", env.meme.id()), "amount": {"Full": {"at_least": "1"}}, "to": null, "rescue_address": null}}
        ]})
        .to_string();
        json!([{"PlachDepositNear": {"dex": env.plach.id(), "amount": (NEAR / 100).to_string(), "msg": msg, "gas": (100 * TGAS).to_string()}}])
    };
    let r = env.exec(&u.device, &u.account, buy("evil.near/xyk", "AQAAAA=="), "p1", NEAR).await?;
    fails_with(&r, "E_PROGRAM_OFF:evil.near/xyk");
    let r = env.exec(&u.device, &u.account, buy("slimedragon.near/xyk", "/////w=="), "p2", NEAR).await?;
    fails_with(&r, "E_BAD_MSG");
    let r = env.exec(&u.device, &u.account, buy("slimedragon.near/xyk", "AA=="), "p3", NEAR).await?;
    fails_with(&r, "E_BAD_MSG");
    // the pinned form passes the execute (the env's Plach entry has no code: its receipt fails, the NEAR comes back)
    let r = env.exec(&u.device, &u.account, buy("slimedragon.near/xyk", "AQAAAA=="), "p4", NEAR).await?;
    assert!(r.is_success(), "{:?}", r.into_result().err());
    Ok(())
}
