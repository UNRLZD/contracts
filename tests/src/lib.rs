//! Sandbox harness: real wrap.near + Rhea (v2.ref-finance.near) imported from mainnet,
//! a mock NEP-141 "MEME" token, global trading-account code, and the factory.
use anyhow::{anyhow, Result};
use near_workspaces::network::Sandbox;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, PublicKey, SecretKey};
use near_workspaces::{Account, AccountId, Contract, Worker};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
pub const TGAS: u64 = 1_000_000_000_000;
pub const FEE_BPS: u128 = 100;
pub const RESERVE: u128 = NEAR / 20;
pub const STORAGE: u128 = 1_250_000_000_000_000_000_000; // 0.00125 NEAR
/// v1.5: the Shards launchpad factory (mainnet id; tokens are `<label>.factory.shardsmarket.near`).
pub const SHARDS_FACTORY: &str = "factory.shardsmarket.near";
/// Shards token `storage_balance_bounds` (min = max = 0.005 NEAR).
pub const SHARDS_STORAGE: u128 = 5_000_000_000_000_000_000_000;
/// Kelytra (`exchange.kelytradevs.near`): the exchange code mainnet runs (view_code on
/// rpc.mainnet.near.org, block 223207019; was 4jqrRK3f until the exchange upgraded) and its
/// launch-token global code. Every suite pins these two, so a Kelytra upgrade is one edit here.
pub const KELYTRA_EXCHANGE_HASH: &str = "BqBdcCAovCVtUoD1sYU2svCsqkGSa77s2Vwa2eUah2Kx";
pub const KELYTRA_TOKEN_HASH: &str = "GnQgLK9T3ryRJyqAav8hztcSuBBwDhnZosWSezCZ75vF";

/// A wasm from `contracts/out/` (built by `build.sh`), or, for the frozen older releases the
/// upgrade/migrate tests need (v1.2 … v1.4.4), from `tests/fixtures/` (v1.4.8, UNR-A-07: committed
/// with `SHA256SUMS`, so the suite runs from a clean public checkout; `out/` wins if present).
pub fn out(name: &str) -> Vec<u8> {
    let dir = env!("CARGO_MANIFEST_DIR");
    same_tree(dir);
    let p = format!("{dir}/../out/{name}.wasm");
    let f = format!("{dir}/fixtures/{name}.wasm");
    std::fs::read(&p).or_else(|_| std::fs::read(&f)).unwrap_or_else(|_| {
        panic!("{p} missing: run contracts/build.sh first (legacy releases: tests/fixtures/{name}.wasm)")
    })
}

/// C70-66: every account release older than 1.6.0 we hold the bytes of, as (name, code): the fixtures, then every wasm
/// in NT_OLD_WASM_DIR (code fetched by hash from a network, not committed).
pub fn older_releases() -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> =
        ["1_2", "1_3_2", "1_4_0", "1_4_1", "1_4_2", "1_4_3", "1_4_4", "1_5_0"]
            .map(|r| (r.to_string(), out(&format!("trading_account_v{r}"))))
            .into();
    if let Ok(d) = std::env::var("NT_OLD_WASM_DIR") {
        for f in std::fs::read_dir(&d).expect("NT_OLD_WASM_DIR") {
            let p = f.expect("NT_OLD_WASM_DIR").path();
            let name = p.file_stem().expect("a file").to_string_lossy().to_string();
            v.push((name, std::fs::read(&p).expect("NT_OLD_WASM_DIR")));
        }
    }
    v
}

/// The wasm paths come from the compiled-in `CARGO_MANIFEST_DIR`. A test binary, or this rlib, that another tree built
/// into a shared CARGO_TARGET_DIR would load that tree's `out/` (2026-11-05: a gate ran another tree's tests and wasm;
/// cargo's fingerprints for workspace members do not depend on the tree's path). Cargo runs a test binary in its own
/// package's directory, which lies inside the `contracts/` that `manifest_dir` belongs to only when the same tree built
/// it. Panics otherwise. Also `scripts/build_guards.sh`.
pub fn same_tree(manifest_dir: &str) {
    let root = std::path::Path::new(manifest_dir).join("..").canonicalize();
    let here = std::env::current_dir().and_then(|d| d.canonicalize());
    match (&root, &here) {
        (Ok(r), Ok(h)) if h.starts_with(r) => {}
        _ => panic!(
            "built from {root:?} but run in {here:?}: another tree's build in a shared CARGO_TARGET_DIR (use this \
             tree's own target)"
        ),
    }
}

pub fn code_hash(code: &[u8]) -> String {
    bs58::encode(Sha256::digest(code)).into_string()
}

/// The staged path's chunk (docs/contracts/ta-170-size-feasibility.md §3.2, §7 item 3): one chunk
/// per transaction, under max_transaction_size (1,572,864 B, protocol 86) with the transaction's
/// own bytes, and under the RPC's 2 MiB body once base64 (4/3).
pub const STAGE_CHUNK: usize = 1_400_000;

/// Gas for re-assembling and deploying `len` staged bytes in one call: the function call plus the
/// deploy receipt, measured at 2.10 + 122.65 TGas per MB (feasibility §3.3); ~1.2x that, capped at
/// the protocol's 1,000 TGas.
fn staged_deploy_gas(len: usize) -> Gas {
    Gas::from_tgas((10 + len as u64 * 150 / 1_000_000).min(1_000))
}

/// Stages `code` on `c` (which runs `global_deployer.wasm`), one chunk per transaction.
async fn stage(c: &Contract, code: &[u8]) -> Result<(u32, [u8; 32])> {
    let chunks = code.chunks(STAGE_CHUNK).collect::<Vec<_>>();
    for (i, chunk) in chunks.iter().enumerate() {
        ok(c.call("stage")
            .args_borsh((i as u32, chunk.to_vec()))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?)?;
    }
    Ok((chunks.len() as u32, Sha256::digest(code).into()))
}

/// THE path every sandbox test publishes global code through (any size up to the staged path's
/// 3.9 MB): `code` is staged on `deployer` in chunks, then one call publishes it (codeHash mode).
/// Returns its hash.
pub async fn publish_global(deployer: &Contract, code: &[u8]) -> Result<String> {
    let (n, h) = stage(deployer, code).await?;
    ok(deployer.call("publish").args_borsh((n, h)).gas(staged_deploy_gas(code.len())).transact().await?)?;
    Ok(code_hash(code))
}

/// The balance a fresh `global_deployer.wasm` account needs to `publish_global(code)` once, from the code's size:
/// the publish burns `global_contract_storage_amount_per_byte` (1e20 yocto, docs/facts/external-facts.md A10) a byte,
/// and the staged chunks (kept) and the deployer's own code stay staked at 1e19 a byte; NEAR covers the staging
/// transactions' gas and the chunks' key overhead. A fixed balance broke when the TA grew (W41: 200 N, short 3.649 N
/// at 1,844,526 B).
pub fn publish_global_balance(code: &[u8]) -> NearToken {
    let staked = (code.len() + out("global_deployer").len()) as u128 * 10u128.pow(19);
    NearToken::from_yoctonear(code.len() as u128 * 10u128.pow(20) + staked + NEAR)
}

/// THE path every sandbox test deploys trading-account code as an account's own (plain) code
/// through, at any size: `global_deployer.wasm` goes on `acc` first, `code` is staged there, and
/// one call replaces it with `code` (the stager's chunks removed, no state left). Returns the
/// account as a contract, as `Account::deploy` does.
pub async fn deploy_code(acc: &Account, code: &[u8]) -> Result<Contract> {
    let c = acc.deploy(&out("global_deployer")).await?.into_result()?;
    let (n, h) = stage(&c, code).await?;
    ok(c.call("install").args_borsh((n, h)).gas(staged_deploy_gas(code.len())).transact().await?)?;
    Ok(c)
}

pub struct Env {
    pub worker: Worker<Sandbox>,
    pub root: Account,
    pub wrap: Contract,
    pub rhea: Contract,
    pub meme: Contract,
    pub factory: Contract,
    pub deployer: Contract,
    pub fees: Account,
    pub admin: Account,
    /// Allowlisted as DCL / Plach but with no contract (shape + refund tests).
    pub dcl: Account,
    pub plach: Account,
    pub code_hash: String,
    pub pool_id: u64,
    /// The account code `Env` published is older than 1.7.0 (it doesn't read the platform config:
    /// no `get_platform_state` export). Its `init` still sends 1.2's DCL registration (`created`).
    pub legacy_code: bool,
    /// `new_with_dexes_unbounded_views`: the node `worker` talks to (stopped when the last `Env` drops).
    _node: Option<std::sync::Arc<near_sandbox::Sandbox>>,
}

/// The gas a plain-door `create_account` attaches: packages/trade/src/onboarding.ts CREATE_ACCOUNT_TGAS (the
/// terminal's), kept here so the suite runs from a public `contracts/` checkout, which has no terminal; pinned equal to
/// the terminal's source by v170_platform_create.rs `terminal_plain_door_gas` and packages/trade onboarding.test.ts.
/// 165: that row's rule, the worst need 149 (1.7.0, BURN_INIT_PLATFORM 85) x 1.1 = 163.9, up to the next 5.
/// The key doors' 1.7.0 attaches the terminal builds (card queue-contract C70-42 B2, round 2): @nt/trade
/// ownerDoorGasTgas, the op's price at the dearest table + the door's own term, 2x its own receipt's burn at the c70_29
/// ceiling (packages/trade/src/owner-gas.ts DOOR_*_OWN_170: add 13, device remove 13, remove 15, set 16, revoke 15, clear
/// 14); packages/trade/src/onboarding.test.ts holds these equal to it. A device key's removal (buildRekeyTx, devices.ts)
/// is priced at its own term, never the revoke. Measured on an ordinary account (v170_owner_gas) and at the c70_29
/// ceiling (v170_config). TA 1.6.0's doors keep their live attaches (owner-gas.ts DOOR_*_160; v170_owner_gas
/// b2r2_160_doors_at_live_attaches_at_worst_state).
pub const DOOR_ADD_KEY: u64 = 60;
pub const DOOR_REMOVE_KEY: u64 = 109;
pub const DOOR_REMOVE_DEVICE_KEY: u64 = 37;
pub const DOOR_SET_AUTOMATION_KEY: u64 = 105;
pub const DOOR_REVOKE_AUTOMATION: u64 = 109;
pub const DOOR_CLEAR_RELAYER_KEY: u64 = 38;

pub const CREATE_GAS: Gas = Gas::from_tgas(170);

/// A number the TypeScript clients send, read from their source: the line `export const <name> = <v>;` in `file` (a
/// path from the monorepo root), `<v>` being `<digits>n`, `<digits>n * TGAS` (gas units returned) or `"<digits>"`.
/// Panics when the line is missing, repeated or of another shape, and in a public `contracts/` checkout (no clients):
/// the rows that check what the clients send run in the monorepo.
pub fn client_const(file: &str, name: &str) -> u128 {
    let p = format!("{}/../../{file}", env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("{p}: {e} (the client rows need the monorepo)"));
    let pre = format!("export const {name} = ");
    let mut hits = src.lines().filter_map(|l| l.strip_prefix(&pre)?.strip_suffix(';'));
    let v = hits.next().unwrap_or_else(|| panic!("{file}: no `{pre}...;` line"));
    assert!(hits.next().is_none(), "{file}: `{pre}` twice");
    let num = |d: &str| d.parse::<u128>().unwrap_or_else(|_| panic!("{file}: {name} = {v}: not a number"));
    if let Some(d) = v.strip_suffix("n * TGAS") {
        num(d) * TGAS as u128
    } else if let Some(d) = v.strip_suffix('n') {
        num(d)
    } else {
        num(v.strip_prefix('"').and_then(|d| d.strip_suffix('"')).unwrap_or(v))
    }
}

/// `wasm` with a custom section appended so that it is exactly `to` bytes long. The protocol charges a contract's
/// loading by its whole length, custom sections included, so `padded(out("trading_account"), 2_000_000)` is this build
/// at the TA's size gate (build.sh, trading-account WASM_MAX_BYTES), loading cost and all.
pub fn padded(mut wasm: Vec<u8>, to: usize) -> Vec<u8> {
    let leb = |mut n: usize| {
        let mut v = vec![];
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                v.push(b);
                return v;
            }
            v.push(b | 0x80);
        }
    };
    let name = b"pad";
    let room = to.checked_sub(wasm.len()).filter(|r| *r > 16).expect("the wasm is already at the size");
    // id (1 B) + leb(size) + size = room
    let size = (1..=5).map(|l| room - 1 - l).find(|s| leb(*s).len() == room - 1 - s).unwrap();
    wasm.push(0);
    wasm.extend(leb(size));
    wasm.extend(leb(name.len()));
    wasm.extend(name);
    wasm.resize(to, 0);
    wasm
}

/// The kind mainnet's admin sets with the 1.7.0 hash (`set_code_hash` `code_kind`): the account reads
/// the platform config at `init` and registers on wNEAR there (not lazy).
pub const PLATFORM_KIND: CodeKindArg = CodeKindArg { platform: true, lazy: false };

/// factory 1.4.0 `CodeKind`, as `set_code_hash` takes it.
#[derive(serde::Serialize, Clone, Copy)]
pub struct CodeKindArg {
    pub platform: bool,
    pub lazy: bool,
}

/// The names a wasm module exports (its export section, id 7). Only for this suite's own wasm.
pub fn wasm_exports(code: &[u8]) -> Vec<String> {
    fn leb(b: &[u8], i: &mut usize) -> usize {
        let (mut v, mut s) = (0usize, 0);
        loop {
            let x = b[*i];
            *i += 1;
            v |= ((x & 0x7f) as usize) << s;
            if x & 0x80 == 0 {
                return v;
            }
            s += 7;
        }
    }
    let mut i = 8;
    while i < code.len() {
        let id = code[i];
        i += 1;
        let len = leb(code, &mut i);
        if id == 7 {
            let mut j = i;
            let n = leb(code, &mut j);
            return (0..n)
                .map(|_| {
                    let l = leb(code, &mut j);
                    let name = String::from_utf8_lossy(&code[j..j + l]).into_owned();
                    j += l + 1; // the name, then the export kind byte
                    leb(code, &mut j); // its index
                    name
                })
                .collect();
        }
        i += len;
    }
    vec![]
}

/// m5 (docs/audit/v170-wp0-review.md): the failed receipts a successful `create_account` may carry,
/// by their executors. None, or on code before 1.7.0 (`legacy`) the one DCL receipt of its `init`
/// (1.2's lean registration, which DCL 2.4.x refuses; inventory C70-01). 1.7.0 code sends nothing to
/// the DCL, so a failed DCL receipt there is an error.
pub fn create_failures_allowed(failed: &[AccountId], dcl: &AccountId, legacy: bool) -> Result<()> {
    match failed {
        [] => Ok(()),
        [f] if legacy && f == dcl => Ok(()),
        _ => Err(anyhow!(
            "receipts failed on {failed:?} (allowed: one on {dcl}, on code before 1.7.0 only; this code is {})",
            if legacy { "pre-1.7.0" } else { "1.7.0+" }
        )),
    }
}

pub struct User {
    pub owner: Account,
    pub account: AccountId,
    pub device: Account,
    pub device_sk: SecretKey,
}

pub async fn sub(root: &Account, name: &str, near: u128) -> Result<Account> {
    Ok(root
        .create_subaccount(name)
        .initial_balance(NearToken::from_yoctonear(near))
        .transact()
        .await?
        .into_result()?)
}

/// Tx and every receipt succeeded.
pub fn okr(r: ExecutionFinalResult) -> Result<ExecutionFinalResult> {
    if !r.is_success() {
        return Err(anyhow!("tx failed: {:?}", r.into_result().err()));
    }
    if let Some(f) = r.receipt_failures().first() {
        return Err(anyhow!("receipt failed: {f:?}"));
    }
    Ok(r)
}

pub fn ok(r: ExecutionFinalResult) -> Result<()> {
    okr(r).map(|_| ())
}

/// Asserts the tx failed with a contract panic carrying exactly `code`.
pub fn fails_with(r: &ExecutionFinalResult, code: &str) {
    assert!(r.is_failure(), "expected {code}, tx succeeded");
    let s = format!("{:?}", r.clone().into_result().err());
    let pat = format!("Smart contract panicked: {code}");
    let exact = s
        .match_indices(&pat)
        .any(|(i, _)| !s[i + pat.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
    // every panic the tx carries, since the outcome's first 600 chars rarely reach one
    let panics: Vec<&str> = s
        .match_indices("Smart contract panicked: ")
        .map(|(i, _)| s[i..].split(['"', '\\']).next().unwrap_or(""))
        .collect();
    assert!(exact, "expected {code}, got {panics:?} in {}", &s[..s.len().min(600)]);
}

/// A transaction's status is Ready once its own receipt has a value, often before the callbacks it scheduled, and it
/// carries only the logs so far. Waits for `event` in those logs: the receipt that logs it has run. About a minute at most.
pub async fn logged_event(
    tx: &near_workspaces::operations::TransactionStatus,
    event: &str,
) -> Result<ExecutionFinalResult> {
    let want = format!("\"event\":\"{event}\"");
    for _ in 0..1200 {
        if let std::task::Poll::Ready(r) = tx.status().await? {
            if r.logs().iter().any(|l| l.contains(&want)) {
                return Ok(r);
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err(anyhow!("{event} never logged by {:?}", tx.hash()))
}

impl Env {
    pub async fn new() -> Result<Self> {
        let var = |k: &str| std::env::var(k).ok().map(|p| std::fs::read(p).expect(k));
        Self::new_with(var("NT_ACCOUNT_WASM"), var("NT_FACTORY_WASM")).await
    }

    /// `new` on a node whose whole-state views have no size limit (`new_with_dexes_unbounded_views`): for rows that
    /// read an account's records after a full listing.
    pub async fn new_unbounded() -> Result<Self> {
        let var = |k: &str| std::env::var(k).ok().map(|p| std::fs::read(p).expect(k));
        Self::new_with_dexes_unbounded_views(var("NT_ACCOUNT_WASM"), var("NT_FACTORY_WASM"), vec![]).await
    }

    /// Same environment with explicit account / factory wasm (default: this build's out/).
    pub async fn new_with(account_wasm: Option<Vec<u8>>, factory_wasm: Option<Vec<u8>>) -> Result<Self> {
        Self::new_with_dexes(account_wasm, factory_wasm, vec![]).await
    }

    /// v1.5: this build + the Shards factory allowlisted as a `ShardsToken` entry (factory 1.2.0).
    pub async fn new_shards() -> Result<Self> {
        Self::new_with_dexes(None, None, vec![json!({"id": SHARDS_FACTORY, "kind": "ShardsToken"})]).await
    }

    /// `extra_dexes` are appended to the factory's allowlist (v1.5: ShardsToken entries).
    pub async fn new_with_dexes(
        account_wasm: Option<Vec<u8>>,
        factory_wasm: Option<Vec<u8>>,
        extra_dexes: Vec<Value>,
    ) -> Result<Self> {
        let worker = near_workspaces::sandbox().await?;
        Self::boot(worker, None, account_wasm, factory_wasm, extra_dexes).await
    }

    /// `new_with_dexes` on a node of its own whose whole-state views have no size limit: neard refuses `view_state`
    /// of an account past `trie_viewer_state_size_limit` (50 kB by default), whatever the prefix, and an account
    /// holding the WP5b Q4 ceiling's 1,514 table rows is past it (TA 1.7.0 WP5b G7). The node is the one
    /// near-workspaces starts (same version, the `registrar` account), with that one setting raised; it lives as long
    /// as the `Env`.
    pub async fn new_with_dexes_unbounded_views(
        account_wasm: Option<Vec<u8>>,
        factory_wasm: Option<Vec<u8>>,
        extra_dexes: Vec<Value>,
    ) -> Result<Self> {
        let config = near_sandbox::SandboxConfig {
            additional_accounts: vec![near_sandbox::GenesisAccount::default_with_name("registrar".parse()?)],
            additional_config: Some(json!({"trie_viewer_state_size_limit": u64::MAX})),
            ..Default::default()
        };
        let node = near_sandbox::Sandbox::start_sandbox_with_config(config).await?;
        let worker = near_workspaces::sandbox()
            .rpc_addr(&node.rpc_addr)
            .validator_key(near_workspaces::network::ValidatorKey::HomeDir(
                node.home_dir.path().to_path_buf(),
            ))
            .await?;
        Self::boot(worker, Some(std::sync::Arc::new(node)), account_wasm, factory_wasm, extra_dexes).await
    }

    /// This build (or NT_ACCOUNT_WASM / NT_FACTORY_WASM) on a node of nearcore `version` (queue-contract Q9: the gas-key
    /// protocol rows run on mainnet's 2.14.1, protocol 88; the rest of the suite stays on near-sandbox's default). A
    /// test binary that also starts a default `Env` would share one binary: near-sandbox sets NEAR_SANDBOX_BIN_PATH
    /// process-wide at its first install (runner/mod.rs:277), so a file using this starts no other kind, and each row
    /// asserts the node's `protocol_version`.
    pub async fn new_on_sandbox_version(version: &str) -> Result<Self> {
        let var = |k: &str| std::env::var(k).ok().map(|p| std::fs::read(p).expect(k));
        let config = near_sandbox::SandboxConfig {
            additional_accounts: vec![near_sandbox::GenesisAccount::default_with_name("registrar".parse()?)],
            ..Default::default()
        };
        let node = near_sandbox::Sandbox::start_sandbox_with_config_and_version(config, version).await?;
        let worker = near_workspaces::sandbox()
            .rpc_addr(&node.rpc_addr)
            .validator_key(near_workspaces::network::ValidatorKey::HomeDir(
                node.home_dir.path().to_path_buf(),
            ))
            .await?;
        Self::boot(
            worker,
            Some(std::sync::Arc::new(node)),
            var("NT_ACCOUNT_WASM"),
            var("NT_FACTORY_WASM"),
            vec![],
        )
        .await
    }

    async fn boot(
        worker: Worker<Sandbox>,
        node: Option<std::sync::Arc<near_sandbox::Sandbox>>,
        account_wasm: Option<Vec<u8>>,
        factory_wasm: Option<Vec<u8>>,
        extra_dexes: Vec<Value>,
    ) -> Result<Self> {
        let root = worker.root_account()?;
        let wrap = install_mainnet(&worker, "wrap.near").await?;
        // Red->green: NT_ACCOUNT_WASM / NT_FACTORY_WASM swap in other builds (e.g. the frozen
        // v1.2 audit copy in audit/contract/wasm/) for the same tests.
        ok(wrap.call("new").args_json(json!({})).transact().await?)?;
        let rhea = install_mainnet(&worker, "v2.ref-finance.near").await?;
        let rhea_owner = sub(&root, "rheaowner", 5_000 * NEAR).await?;
        ok(rhea
            .call("new")
            .args_json(json!({"owner_id": rhea_owner.id(), "boost_farm_id": rhea_owner.id(), "burrowland_id": rhea_owner.id(), "exchange_fee": 4, "referral_fee": 1}))
            .transact()
            .await?)?;
        // as on mainnet (v2.ref-finance.near metadata().wnear_id = "wrap.near", read 2026-10-03):
        // without it Rhea never unwraps, whatever a swap msg's skip_unwrap_near says
        ok(rhea_owner
            .call(rhea.id(), "modify_wnear_id")
            .args_json(json!({"wnear_id": wrap.id()}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)?;
        let meme_acc = sub(&root, "meme", 50 * NEAR).await?;
        let meme = meme_acc.deploy(&out("mock_ft")).await?.into_result()?;
        ok(meme.call("new").transact().await?)?;

        // Rhea pool wNEAR/MEME with liquidity 1000 NEAR : 1_000_000 MEME (1e18 decimals).
        let meme_liq: u128 = 1_000_000 * 10u128.pow(18);
        for acc in [rhea.id(), rhea_owner.id()] {
            ok(rhea_owner
                .call(wrap.id(), "storage_deposit")
                .args_json(json!({"account_id": acc}))
                .deposit(NearToken::from_millinear(125))
                .transact()
                .await?)?;
            ok(meme.call("mint").args_json(json!({"account_id": acc, "amount": "0"})).transact().await?)?;
        }
        ok(meme
            .call("mint")
            .args_json(json!({"account_id": rhea_owner.id(), "amount": meme_liq.to_string()}))
            .transact()
            .await?)?;
        ok(rhea_owner
            .call(rhea.id(), "storage_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_near(1))
            .transact()
            .await?)?;
        ok(rhea_owner
            .call(rhea.id(), "extend_whitelisted_tokens")
            .args_json(json!({"tokens": [wrap.id(), meme.id()]}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)?;
        let pid = rhea_owner
            .call(rhea.id(), "add_simple_pool")
            .args_json(json!({"tokens": [wrap.id(), meme.id()], "fee": 25}))
            .deposit(NearToken::from_millinear(100))
            .transact()
            .await?;
        let pool_id: u64 = okr(pid)?.json()?;
        ok(rhea_owner
            .call(wrap.id(), "near_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_near(1000))
            .transact()
            .await?)?;
        for (tok, amt) in [(wrap.id(), 1000 * NEAR), (meme.id(), meme_liq)] {
            ok(rhea_owner
                .call(tok, "ft_transfer_call")
                .args_json(json!({"receiver_id": rhea.id(), "amount": amt.to_string(), "msg": ""}))
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
        }
        ok(rhea_owner
            .call(rhea.id(), "add_liquidity")
            .args_json(
                json!({"pool_id": pool_id, "amounts": [(1000 * NEAR).to_string(), meme_liq.to_string()]}),
            )
            .deposit(NearToken::from_millinear(10))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;

        // Global code + factory. v1.6: global code storage costs ~0.1 N/KB (a ~600 KB TA ~60 N), so
        // the deployer is funded for several codes per test.
        let deployer = sub(&root, "gdeploy", 2_000 * NEAR)
            .await?
            .deploy(&out("global_deployer"))
            .await?
            .into_result()?;
        let code = account_wasm.unwrap_or_else(|| out("trading_account"));
        let code_hash = publish_global(&deployer, &code).await?;
        let fees = sub(&root, "fees", NEAR).await?;
        let admin = sub(&root, "admin", 10 * NEAR).await?;
        // Real Rhea DCL code at dcl.<root>: whatever mainnet dclv2.ref-labs.near runs now
        // (`mainnet_code` reads the live hash each run; 2.4.2 3G34Nhjm at block 223,213,312).
        let dcl_c =
            install_code(&worker, &format!("dcl.{}", root.id()), &mainnet_code("dclv2.ref-labs.near").await?)
                .await?;
        ok(dcl_c
            .call("new")
            .args_json(json!({"owner_id": rhea_owner.id(), "wnear_id": wrap.id(), "farming_contract_id": rhea_owner.id()}))
            .transact()
            .await?)?;
        let dcl = dcl_c.as_account().clone();
        let plach = sub(&root, "plach", NEAR).await?;
        let factory_code = factory_wasm.unwrap_or_else(|| out("factory"));
        let dexes: Vec<Value> = [
            vec![
                json!({"id": rhea.id(), "kind": "RheaClassic"}),
                json!({"id": dcl.id(), "kind": "RheaDcl"}),
                json!({"id": plach.id(), "kind": "Plach"}),
            ],
            extra_dexes,
        ]
        .concat();
        let factory = sub(&root, "tt", 50 * NEAR).await?.deploy(&factory_code).await?.into_result()?;
        ok(factory
            .call("new")
            .args_json(json!({
                "admin": admin.id(),
                "code_hash": code_hash,
                "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": fees.id()},
                "dex_allowlist": dexes,
                "wrap": wrap.id(),
                // factory 1.3.0: no code-hash timelock in the sandbox (the suite can't fast-forward
                // 24 h); older factory code ignores the field
                "code_timelock_ns": "0",
            }))
            .transact()
            .await?)?;
        // M2 (v170-wp0-review.md): code that reads the platform config (1.7.0+) gets the kind mainnet's
        // admin sets with its hash, so every sandbox account on it takes the platform create path
        // (the config, the factory-paid allocation, the platform init gas). Older code keeps the
        // legacy kind, as on mainnet; so does a factory before 1.4.0 (no code kinds: no get_code_kind).
        let legacy_code = !wasm_exports(&code).iter().any(|e| e == "get_platform_state");
        if !legacy_code && factory.view("get_code_kind").await.is_ok() {
            ok(admin
                .call(factory.id(), "set_code_hash")
                .args_json(json!({"code_hash": code_hash, "code_kind": PLATFORM_KIND}))
                .deposit(NearToken::from_yoctonear(1))
                .transact()
                .await?)?;
        }
        Ok(Self {
            worker,
            root,
            wrap,
            rhea,
            meme,
            factory,
            deployer,
            fees,
            admin,
            dcl,
            plach,
            code_hash,
            pool_id,
            legacy_code,
            _node: node,
        })
    }

    /// DCL pool wNEAR/MEME (fee 2000) with liquidity around point 0; returns the pool id.
    pub async fn dcl_pool(&self) -> Result<String> {
        let lp = sub(&self.root, "dcllp", 200 * NEAR).await?;
        let dcl = self.dcl.id();
        ok(self.meme.call("mint").args_json(json!({"account_id": dcl, "amount": "0"})).transact().await?)?;
        ok(lp
            .call(self.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": dcl}))
            .deposit(NearToken::from_yoctonear(STORAGE))
            .transact()
            .await?)?;
        let r = lp
            .call(dcl, "create_pool")
            .args_json(
                json!({"token_a": self.wrap.id(), "token_b": self.meme.id(), "fee": 2000, "init_point": 0}),
            )
            .deposit(NearToken::from_near(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?;
        let pid: String = okr(r)?.json()?;
        ok(lp
            .call(dcl, "storage_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_near(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)?;
        ok(lp
            .call(self.wrap.id(), "storage_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_yoctonear(STORAGE))
            .transact()
            .await?)?;
        ok(lp
            .call(self.wrap.id(), "near_deposit")
            .args_json(json!({}))
            .deposit(NearToken::from_near(100))
            .transact()
            .await?)?;
        ok(self
            .meme
            .call("mint")
            .args_json(json!({"account_id": lp.id(), "amount": (100 * NEAR).to_string()}))
            .transact()
            .await?)?;
        dcl_register_tokens(&lp, dcl, &[self.wrap.id(), self.meme.id()]).await?;
        for t in [self.wrap.id(), self.meme.id()] {
            ok(lp
                .call(t, "ft_transfer_call")
                .args_json(
                    json!({"receiver_id": dcl, "amount": (100 * NEAR).to_string(), "msg": "\"Deposit\""}),
                )
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(100))
                .transact()
                .await?)?;
        }
        ok(lp.call(dcl, "add_liquidity").args_json(json!({"pool_id": pid, "left_point": -8000, "right_point": 8000,
            "amount_x": (90 * NEAR).to_string(), "amount_y": (90 * NEAR).to_string(), "min_amount_x": "0", "min_amount_y": "0"}))
            .gas(Gas::from_tgas(200)).transact().await?)?;
        Ok(pid)
    }

    pub fn dcl_buy_ops(&self, pid: &str, amount: u128, min_out: u128, register_out: bool) -> Value {
        let mut ops = vec![];
        if register_out {
            ops.push(json!({"StorageDeposit": {"token": self.meme.id(), "amount": STORAGE.to_string()}}));
        }
        ops.push(json!({"NearDeposit": {"amount": amount.to_string()}}));
        let msg = json!({"Swap": {"pool_ids": [pid], "output_token": self.meme.id(), "min_output_amount": min_out.to_string(), "skip_unwrap_near": true}}).to_string();
        ops.push(json!({"FtTransferCall": {"token": self.wrap.id(), "receiver_id": self.dcl.id(), "amount": amount.to_string(), "msg": msg, "gas": (100 * TGAS).to_string()}}));
        Value::Array(ops)
    }

    pub async fn dcl_storage(&self, id: &AccountId) -> Result<Value> {
        Ok(self
            .worker
            .view(self.dcl.id(), "storage_balance_of")
            .args_json(json!({"account_id": id}))
            .await?
            .json()?)
    }

    pub async fn account_for(&self, owner: &AccountId) -> Result<AccountId> {
        Ok(self.factory.view("account_for").args_json(json!({"owner": owner})).await?.json()?)
    }

    /// A `create_account` succeeded. Code before 1.7.0 (the upgrade tests' old builds) still sends
    /// 1.2's lean DCL registration at `init`, which the live DCL 2.4.x refuses (no storage_withdraw;
    /// refunded, the account is made: mainnet's 83 of 83 since 29 Oct, inventory C70-01). On that
    /// code (`legacy_code`) that one receipt, on the DCL, is allowed; 1.7.0 sends none
    /// (tests/dcl.rs init_registers_nothing_on_dcl), and any other failure fails
    /// (`create_failures_allowed`).
    pub fn created(&self, r: ExecutionFinalResult) -> Result<()> {
        if !r.is_success() {
            return ok(r);
        }
        let failed: Vec<AccountId> = r.receipt_failures().iter().map(|f| f.executor_id.clone()).collect();
        create_failures_allowed(&failed, self.dcl.id(), self.legacy_code)
            .map_err(|e| anyhow!("{e}: {:?}", r.receipt_failures()))
    }

    /// Owner wallet + trading account created through the factory with a fresh device key.
    pub async fn user(&self, name: &str, fund: u128, caps: (u128, u128)) -> Result<User> {
        let owner = sub(&self.root, name, fund + 20 * NEAR).await?;
        let device_sk = SecretKey::from_random(KeyType::ED25519);
        let r = owner
            .call(self.factory.id(), "create_account")
            .args_json(json!({"device_public_key": device_sk.public_key(), "caps": caps_json(caps)}))
            .deposit(NearToken::from_yoctonear(fund))
            .gas(CREATE_GAS)
            .transact()
            .await?;
        self.created(r)?;
        // v1.1: `init` registers the account on wNEAR itself; no separate step.
        let account = self.account_for(owner.id()).await?;
        let device = Account::from_secret_key(account.clone(), device_sk.clone(), &self.worker);
        Ok(User { owner, account, device, device_sk })
    }

    pub async fn near_balance(&self, id: &AccountId) -> Result<u128> {
        Ok(self.worker.view_account(id).await?.balance.as_yoctonear())
    }

    pub async fn ft_balance(&self, token: &AccountId, id: &AccountId) -> Result<u128> {
        let v: String =
            self.worker.view(token, "ft_balance_of").args_json(json!({"account_id": id})).await?.json()?;
        Ok(v.parse()?)
    }

    pub async fn now_ns(&self) -> Result<u64> {
        Ok(self.worker.view_block().await?.timestamp())
    }

    pub async fn day_spent(&self, u: &User) -> Result<u128> {
        let v: Value = self.worker.view(&u.account, "get_day").await?.json()?;
        Ok(v["spent_yocto"].as_str().unwrap().parse()?)
    }

    pub async fn config(&self, id: &AccountId) -> Result<Value> {
        Ok(self.worker.view(id, "get_config").await?.json()?)
    }

    /// Raw RPC access-key list (near-workspaces cannot decode gas keys).
    pub async fn access_keys(&self, id: &AccountId) -> Result<Vec<Value>> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "query",
            "params": {"request_type": "view_access_key_list", "finality": "optimistic", "account_id": id}});
        let v: Value =
            reqwest::Client::new().post(self.worker.rpc_addr()).json(&body).send().await?.json().await?;
        v["result"]["keys"].as_array().cloned().ok_or_else(|| anyhow!("bad rpc: {v}"))
    }

    pub async fn tx_status(&self, hash: &str, sender: &AccountId) -> Result<Value> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
            "params": {"tx_hash": hash, "sender_account_id": sender, "wait_until": "FINAL"}});
        let v: Value =
            reqwest::Client::new().post(self.worker.rpc_addr()).json(&body).send().await?.json().await?;
        v.get("result").cloned().ok_or_else(|| anyhow!("bad rpc: {v}"))
    }

    pub async fn global_hash(&self, id: &AccountId) -> Result<Option<String>> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "query",
            "params": {"request_type": "view_account", "finality": "optimistic", "account_id": id}});
        let v: Value =
            reqwest::Client::new().post(self.worker.rpc_addr()).json(&body).send().await?.json().await?;
        Ok(v["result"]["global_contract_hash"].as_str().map(String::from))
    }

    /// Deploys extra global code (e.g. the upgrade-test build); returns its hash.
    pub async fn deploy_global(&self, code: Vec<u8>) -> Result<String> {
        publish_global(&self.deployer, &code).await
    }

    pub async fn expected_out(
        &self,
        token_in: &AccountId,
        amount: u128,
        token_out: &AccountId,
    ) -> Result<u128> {
        let v: String = self
            .rhea
            .view("get_return")
            .args_json(json!({"pool_id": self.pool_id, "token_in": token_in, "amount_in": amount.to_string(), "token_out": token_out}))
            .await?
            .json()?;
        Ok(v.parse()?)
    }

    pub fn rhea_msg(
        &self,
        token_in: &AccountId,
        token_out: &AccountId,
        amount: u128,
        min_out: u128,
        unwrap: bool,
    ) -> String {
        json!({"force": 0, "actions": [{"pool_id": self.pool_id, "token_in": token_in, "token_out": token_out,
            "amount_in": amount.to_string(), "amount_out": "0", "min_amount_out": min_out.to_string()}],
            "skip_unwrap_near": !unwrap})
        .to_string()
    }

    /// Router-shaped buy: storage for output token + wrap + ft_transfer_call.
    pub fn buy_ops(&self, amount: u128, min_out: u128, with_storage: bool) -> Value {
        let mut ops = vec![];
        if with_storage {
            ops.push(json!({"StorageDeposit": {"token": self.meme.id(), "amount": STORAGE.to_string()}}));
        }
        ops.push(json!({"NearDeposit": {"amount": amount.to_string()}}));
        ops.push(json!({"FtTransferCall": {"token": self.wrap.id(), "receiver_id": self.rhea.id(), "amount": amount.to_string(),
            "msg": self.rhea_msg(self.wrap.id(), self.meme.id(), amount, min_out, false), "gas": (150 * TGAS).to_string()}}));
        Value::Array(ops)
    }

    pub fn sell_ops(&self, amount: u128, min_out: u128, unwrap: bool) -> Value {
        json!([{"FtTransferCall": {"token": self.meme.id(), "receiver_id": self.rhea.id(), "amount": amount.to_string(),
            "msg": self.rhea_msg(self.meme.id(), self.wrap.id(), amount, min_out, unwrap), "gas": (150 * TGAS).to_string()}}])
    }

    /// `execute` by `u`'s device key with the top-level `builder` (TA 1.7.0, C70-40), 60s expiry.
    pub async fn exec_b(
        &self,
        u: &User,
        ops: Value,
        id: &str,
        max_in: u128,
        builder: Value,
    ) -> Result<ExecutionFinalResult> {
        self.exec_b_tgas(u, ops, id, max_in, builder, 300).await
    }

    /// `exec_b` with `tgas` attached (a 1.7.0 Chain past 300 TGas: `chain_tgas_170()`).
    pub async fn exec_b_tgas(
        &self,
        u: &User,
        ops: Value,
        id: &str,
        max_in: u128,
        builder: Value,
        tgas: u64,
    ) -> Result<ExecutionFinalResult> {
        let exp = self.now_ns().await? + 60_000_000_000;
        Ok(u.device
            .call(&u.account, "execute")
            .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": exp.to_string(),
                "max_in_yocto": max_in.to_string(), "builder": builder}))
            .gas(Gas::from_tgas(tgas))
            .transact()
            .await?)
    }

    /// `execute` signed by `signer` (normally the device key) with a fresh 60s expiry.
    pub async fn exec(
        &self,
        signer: &Account,
        account: &AccountId,
        ops: Value,
        id: &str,
        max_in: u128,
    ) -> Result<ExecutionFinalResult> {
        let exp = self.now_ns().await? + 60_000_000_000;
        self.exec_at(signer, account, ops, id, max_in, exp).await
    }

    pub async fn exec_at(
        &self,
        signer: &Account,
        account: &AccountId,
        ops: Value,
        id: &str,
        max_in: u128,
        expires_at_ns: u64,
    ) -> Result<ExecutionFinalResult> {
        self.exec_tgas(signer, account, ops, id, max_in, expires_at_ns, 300).await
    }

    /// `exec` at the clients' attach for `ops` (`ceiling::client_tgas`: the run + GAS_OVERHEAD + 10, from
    /// contracts/ta-chain-gas.json): a 1.7.0 shape whose run is past 300 - GAS_OVERHEAD.
    pub async fn exec_client(
        &self,
        signer: &Account,
        account: &AccountId,
        ops: Value,
        id: &str,
        max_in: u128,
    ) -> Result<ExecutionFinalResult> {
        let exp = self.now_ns().await? + 60_000_000_000;
        let tgas = ceiling::client_tgas(&ops);
        self.exec_tgas(signer, account, ops, id, max_in, exp, tgas).await
    }

    /// `exec_at` with `tgas` attached (a 1.7.0 Chain past 300 TGas: the clients attach its need + 25, up to the
    /// transaction's 1,000).
    #[allow(clippy::too_many_arguments)]
    pub async fn exec_tgas(
        &self,
        signer: &Account,
        account: &AccountId,
        ops: Value,
        id: &str,
        max_in: u128,
        expires_at_ns: u64,
        tgas: u64,
    ) -> Result<ExecutionFinalResult> {
        Ok(signer
            .call(account, "execute")
            .args_json(json!({"ops": ops, "client_order_id": id, "expires_at_ns": expires_at_ns.to_string(), "max_in_yocto": max_in.to_string()}))
            .gas(Gas::from_tgas(tgas))
            .transact()
            .await?)
    }
}

/// TA 1.7.0 C70-28: a stored order's fire names the revision it was decided on (`execute_order`'s `revision`),
/// else `E_ORDER_CHANGED`. The revision a fresh read of order `id` shows; "0" where there is none (no such order,
/// a continuation id, or a build without the rule, which ignores the argument). A suite that fires on the terms
/// it just read passes this (`viewer`: any account, e.g. the fire's signer).
pub async fn revision(viewer: &Account, account: &AccountId, id: &str) -> Result<String> {
    let v: Value = viewer.view(account, "get_order").args_json(json!({"order_id": id})).await?.json()?;
    Ok(v["revision"].as_str().unwrap_or("0").to_string())
}

/// DCL 2.4.x: an LP's inner deposit (`ft_transfer_call` msg "Deposit") needs the token registered
/// for that user first: E016 "token not registered" without it, E104 with 1 yocto (probed on BzhtCC,
/// 2026-11-05). LP setup only: a swap (`ft_transfer_call` with a Swap msg) deposits nothing.
pub async fn dcl_register_tokens(lp: &Account, dcl: &AccountId, tokens: &[&AccountId]) -> Result<()> {
    ok(lp
        .call(dcl, "register_tokens")
        .args_json(json!({ "token_ids": tokens }))
        .deposit(NearToken::from_near(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)
}

/// Mainnet code for `id` as deployed NOW: the live `code_hash` is read (`view_account`, once per id
/// per test process) and the cache under tests/.cache/ is used only when its bytes hash to it;
/// otherwise the code is fetched again and checked against that hash. WP0 (CTO 2026-11-05): a gate
/// that ran on a cached DCL four versions old proved nothing about today's venues. Each id's live
/// hash is appended to tests/.cache/ran.log (`<id> <hash>`), the record of what the sandbox ran.
pub async fn mainnet_code(id: &str) -> Result<Vec<u8>> {
    static LIVE: std::sync::OnceLock<tokio::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>> =
        std::sync::OnceLock::new();
    let mut live = LIVE.get_or_init(Default::default).lock().await;
    if let Some(b) = live.get(id) {
        return Ok(b.clone());
    }
    let dir = format!("{}/.cache", env!("CARGO_MANIFEST_DIR"));
    let path = format!("{dir}/{id}.wasm");
    let acct = match mainnet_rpc(&json!({"jsonrpc": "2.0", "id": 1, "method": "query",
        "params": {"request_type": "view_account", "finality": "final", "account_id": id}}))
    .await
    {
        Ok(a) => a,
        // a venue account deleted on mainnet has no current code: its cached copy is the only one,
        // recorded as such in ran.log
        Err(e) if e.to_string().contains("UNKNOWN_ACCOUNT") && std::fs::metadata(&path).is_ok() => {
            let code = std::fs::read(&path)?;
            use std::io::Write;
            std::fs::OpenOptions::new().create(true).append(true).open(format!("{dir}/ran.log"))?.write_all(
                format!(
                    "{id} {} (deleted on mainnet: cached)\n",
                    bs58::encode(Sha256::digest(&code)).into_string()
                )
                .as_bytes(),
            )?;
            live.insert(id.to_string(), code.clone());
            return Ok(code);
        }
        Err(e) => return Err(e),
    };
    // an account on a NEP-591 global contract has code_hash 111…1 and the code's hash in
    // `global_contract_hash` (one by account id names no hash: view_code alone then says what runs)
    let want = acct["result"]["global_contract_hash"]
        .as_str()
        .or(acct["result"]["code_hash"].as_str().filter(|h| *h != "11111111111111111111111111111111"))
        .map(str::to_string);
    let hash = |b: &[u8]| bs58::encode(Sha256::digest(b)).into_string();
    let code = match std::fs::read(&path) {
        Ok(b) if want.as_deref() == Some(hash(&b).as_str()) => b,
        _ => {
            std::fs::create_dir_all(&dir)?;
            let body = json!({"jsonrpc": "2.0", "id": 1, "method": "query",
                "params": {"request_type": "view_code", "finality": "final", "account_id": id}});
            let v = mainnet_rpc(&body).await?;
            let b64 = v["result"]["code_base64"].as_str().ok_or_else(|| anyhow!("no code for {id}: {v}"))?;
            use base64::Engine;
            let code = base64::engine::general_purpose::STANDARD.decode(b64)?;
            if want.as_ref().is_some_and(|w| *w != hash(&code)) {
                // the account was upgraded between the two reads: the next run reads both again
                return Err(anyhow!("{id}: view_code hashes to {}, view_account says {want:?}", hash(&code)));
            }
            let tmp = format!("{path}.{}", std::process::id());
            std::fs::write(&tmp, &code)?;
            std::fs::rename(&tmp, &path)?;
            code
        }
    };
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{dir}/ran.log"))?
        .write_all(format!("{id} {}\n", hash(&code)).as_bytes())?;
    live.insert(id.to_string(), code.clone());
    Ok(code)
}

/// Mainnet JSON-RPC for the fork tests, made deterministic under the free tiers' rate limits
/// (fastnear answers 429 under a burst): one request at a time per test process, at least 300 ms
/// apart, exponential back-off (0.5 s doubling to 30 s, ≈ 3 min in all) and rotation across the
/// keyless providers of docs/rpc-providers.md. A definitive error (unknown account, state too large)
/// returns at once.
pub async fn mainnet_rpc(body: &Value) -> Result<Value> {
    use std::time::{Duration, Instant};
    static GATE: std::sync::OnceLock<tokio::sync::Mutex<Option<Instant>>> = std::sync::OnceLock::new();
    const ENDPOINTS: [&str; 3] =
        ["https://free.rpc.fastnear.com", "https://rpc.mainnet.fastnear.com", "https://rpc.intea.rs"];
    let mut last_call = GATE.get_or_init(|| tokio::sync::Mutex::new(None)).lock().await;
    let mut last = String::new();
    // TOO_LARGE_CONTRACT_STATE is each provider's own view_state limit (rpc.intea.rs served an
    // account the fastnear and near.org RPCs refuse, 2026-10-08): the next provider is asked, and
    // only when every one refused does the read fail
    let mut too_large = [false; ENDPOINTS.len()];
    for attempt in 0..10u32 {
        if too_large[attempt as usize % ENDPOINTS.len()] {
            continue;
        }
        if let Some(t) = *last_call {
            let gap = Duration::from_millis(300);
            if t.elapsed() < gap {
                tokio::time::sleep(gap - t.elapsed()).await;
            }
        }
        let url = ENDPOINTS[attempt as usize % ENDPOINTS.len()];
        let r = reqwest::Client::new().post(url).json(body).timeout(Duration::from_secs(30)).send().await;
        *last_call = Some(Instant::now());
        match r {
            Ok(r) => {
                let status = r.status();
                let v: Value = r.json().await.unwrap_or_default();
                if v.get("result").is_some() {
                    return Ok(v);
                }
                last = format!("{url} {status}: {v}");
                if last.contains("TOO_LARGE") {
                    too_large[attempt as usize % ENDPOINTS.len()] = true;
                    if too_large.iter().all(|x| *x) {
                        break;
                    }
                    continue;
                }
                if last.contains("UNKNOWN_ACCOUNT") {
                    break;
                }
            }
            Err(e) => last = format!("{url}: {e}"),
        }
        tokio::time::sleep(Duration::from_millis((500u64 << attempt.min(6)).min(30_000))).await;
    }
    Err(anyhow!("mainnet rpc {body}: {last}"))
}

/// Installs mainnet code at the same account id in the sandbox (state patch, no data).
pub async fn install_mainnet(worker: &Worker<Sandbox>, id: &str) -> Result<Contract> {
    install_code(worker, id, &mainnet_code(id).await?).await
}

/// Installs `code` at `id` (created if missing) with a big balance and a fresh full-access key.
pub async fn install_code(worker: &Worker<Sandbox>, id: &str, code: &[u8]) -> Result<Contract> {
    let aid: AccountId = id.parse()?;
    let mut acct =
        near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(100_000));
    acct.storage_usage = Some(code.len() as u64 + 1_000);
    worker.patch(&aid).account(acct).code(code).transact().await?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    worker
        .patch(&aid)
        .access_key(sk.public_key(), near_workspaces::AccessKey::full_access())
        .transact()
        .await?;
    Ok(Contract::from_secret_key(aid, sk, worker))
}

pub fn caps_json((t, d): (u128, u128)) -> Value {
    json!({"max_trade_yocto": t.to_string(), "daily_cap_yocto": d.to_string()})
}

pub fn fee(x: u128) -> u128 {
    x / 10_000 * FEE_BPS + x % 10_000 * FEE_BPS / 10_000
}

pub fn pk_str(pk: &PublicKey) -> String {
    serde_json::to_value(pk).unwrap().as_str().unwrap().to_string()
}

// ---------------- v1.5 Shards (real token wasm) ----------------

/// Shards token templates: (cache name, mainnet token that runs it, has `activate`, v2.5).
pub const SHARDS_TEMPLATES: [(&str, &str, bool, bool); 4] = [
    ("v0_1_0", "l000001.factory.shardsmarket.near", false, false), // BqWmwKZ5…
    ("v0_2_0", "l000101.factory.shardsmarket.near", true, false),  // 2nD3b7Y9…
    ("v0_2_0_6uqY", "l000230.factory.shardsmarket.near", true, true), // 6uqYcTCa… (v2.5)
    ("v0_2_0_EzdS", "l000233.factory.shardsmarket.near", true, true), // EzdS4z28… (v2.5, current)
];

/// Real Shards token code (`tests/.cache/shards_token_<t>.wasm`, fetched from mainnet if missing).
pub async fn shards_wasm(t: &str) -> Result<Vec<u8>> {
    let path = format!("{}/.cache/shards_token_{t}.wasm", env!("CARGO_MANIFEST_DIR"));
    if let Ok(b) = std::fs::read(&path) {
        return Ok(b);
    }
    let src = SHARDS_TEMPLATES.iter().find(|x| x.0 == t).ok_or_else(|| anyhow!("unknown template {t}"))?.1;
    let code = mainnet_code(src).await?;
    std::fs::write(&path, &code)?;
    Ok(code)
}

/// `factory.shardsmarket.near` (no code, full-access key): the only account that may `new` a
/// Shards token, as on mainnet.
pub async fn shards_factory(worker: &Worker<Sandbox>) -> Result<Account> {
    let aid: AccountId = SHARDS_FACTORY.parse()?;
    let sk = SecretKey::from_random(KeyType::ED25519);
    worker
        .patch(&aid)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(10_000)))
        .access_key(sk.public_key(), near_workspaces::AccessKey::full_access())
        .transact()
        .await?;
    // v2.5 terms name a burner; create it so payouts to it can land.
    let bid: AccountId = "burn.shardsmarket.near".parse()?;
    worker
        .patch(&bid)
        .account(near_workspaces::types::AccountDetailsPatch::default().balance(NearToken::from_near(1)))
        .transact()
        .await?;
    Ok(Account::from_secret_key(aid, sk, worker))
}

/// A NEAR-paired Shards token `id` (any id: the suffix rule is the trading account's business)
/// running template `t`, initialised by `factory` as mainnet's `create_launch` does
/// (`new{config, factory_id, request_id, terms?, venue?, upgrade_deadline_ns?}`, wrap registration,
/// `activate`). `taxes` = (buy_tax_bps, sell_tax_bps).
pub async fn shards_token(
    env: &Env,
    factory: &Account,
    id: &str,
    t: &str,
    taxes: (u16, u16),
) -> Result<Contract> {
    shards_token_on(&env.worker, env.wrap.id(), env.root.id(), factory, id, t, taxes).await
}

/// `shards_token` without an `Env` (wrap = `wrap`, creator/fee recipient = `creator`).
pub async fn shards_token_on(
    worker: &Worker<Sandbox>,
    wrap: &AccountId,
    creator: &AccountId,
    factory: &Account,
    id: &str,
    t: &str,
    taxes: (u16, u16),
) -> Result<Contract> {
    let (_, _, activate, v25) =
        *SHARDS_TEMPLATES.iter().find(|x| x.0 == t).ok_or_else(|| anyhow!("unknown template {t}"))?;
    let token = install_code(worker, id, &shards_wasm(t).await?).await?;
    let config = json!({"schema_version": 2, "market_model": "VIRTUAL_CURVE_TO_LOCAL_AMM",
        "quote_asset_id": wrap, "token_decimals": 18,
        "initial_supply": "1000000000000000000000000000", "sale_inventory": "750000000000000000000000000",
        "amm_inventory": "250000000000000000000000000", "virtual_token_reserve": "1125000000000000000000000000",
        "virtual_quote_reserve": "1000000000000000000000000000", "buy_tax_bps": taxes.0, "sell_tax_bps": taxes.1,
        "platform_share_of_tax_bps": 2000,
        "allocation": {"creator_bps": 10000, "buyback_burn_bps": 0, "dividends_bps": 0, "liquidity_bps": 0},
        "curve_lp_fee_bps": 0, "amm_lp_fee_bps": 100, "lp_fee_accounting": "SEGREGATED",
        "payout_asset_policy": "SAME_AS_QUOTE", "opening_surcharge": {"enabled": false},
        "cto_policy": "PLATFORM_ASSISTED_FUTURE_FEES",
        "core_upgrade_policy": if v25 { "OWNER_UPGRADEABLE_UNTIL_DEADLINE" } else { "IMMUTABLE_AFTER_ACTIVATION" },
        "creator_id": creator, "fee_recipient_id": creator, "public_lp_enabled": false,
        "metadata": {"name": "Sandbox", "symbol": "SBX", "image_ref": "ipfs://bafybeic54ldquk22pdjq6lq6mj7ipegalti3gv7ymlhhren3rbtk5rots4", "image_hash":
            "51c74f69a6f0455f4091f2c62042bd00bee139915101431a1fd4adf0a7be4138", "description": null,
            "website": null, "twitter": null, "telegram": null}});
    let mut args = json!({"config": config, "factory_id": factory.id(), "request_id": format!("req-{id}")});
    if t != "v0_1_0" {
        args["terms"] = json!({"quote_asset_id": wrap, "quote_decimals": 24, "quote_kind": "wrapped_near",
            "quote_unit": NEAR.to_string(), "min_buy": "1", "burner_id": "burn.shardsmarket.near"});
    }
    if v25 {
        args["venue"] = json!({"intents_id": "intents.near", "refused_venues": [], "pool": null});
        let deadline = worker.view_block().await?.timestamp() + 6 * 86_400 * 1_000_000_000;
        args["upgrade_deadline_ns"] = json!(deadline.to_string());
    }
    ok(factory.call(token.id(), "new").args_json(args).gas(Gas::from_tgas(100)).transact().await?)?;
    ok(factory
        .call(wrap, "storage_deposit")
        .args_json(json!({"account_id": token.id(), "registration_only": true}))
        .deposit(NearToken::from_yoctonear(STORAGE))
        .transact()
        .await?)?;
    if activate {
        ok(factory
            .call(token.id(), "activate")
            .args_json(json!({}))
            .gas(Gas::from_tgas(30))
            .transact()
            .await?)?;
    }
    Ok(token)
}

/// The msg the trading account builds for a Shards buy (`BuyMessage`, 6 fields).
pub fn shards_buy_msg(order_id: &str, min_out: u128, deadline_ns: u64) -> String {
    json!({"v": 1, "action": "buy", "order_id": order_id, "min_amount_out": min_out.to_string(),
        "max_total_fee_bps": 1100, "deadline_ns": deadline_ns.to_string()})
    .to_string()
}

/// Gas burnt per receipt of `r` as `(executor, TGas)` (gas measurements).
/// What the 1.7.0 clients attach to an 80/80 DEX Chain buy with its three deposits (NearDeposit, StorageDeposit Q and
/// the output's): its run budget (NearDeposit 3 + 5, each deposit 10 + 5, the legs 80 + 80 + CHAIN_OVERHEAD_TGAS + 5,
/// the swap callback GAS_CALLBACK + 5) + the entry's executeMargin (GAS_OVERHEAD + 10), each read from
/// contracts/ta-chain-gas.json "1.7.0" (`ceiling::entry_tgas`): 354 at GAS_OVERHEAD 28 (W24), 345 at 19 with overhead
/// 86 and GAS_CALLBACK 22 (CTO 25 Nov 13:38Z; 317 at 66 and 14, X70-38 and WP5b Q-E), past 1.6.0's 300 cap (v170_chains
/// `c70_85_relayer_dex_chain_80_80_at_its_need` lands its need, the attach less the 10).
/// TGas a 1.7.0 Nearrr buy declares (venues/factory.rs nearrr_buy_plan, E_GAS below it): GAS_TAX_VIEW 5 +
/// GAS_CB_NEARRR 252 − GAS_CALLBACK 22 = 235 (on_nearrr_before's own 18, on_nearrr_tax's own 17, CTO 25 Nov 13:38Z;
/// 221 before). The clients' copy: packages/trade/src/venues/pads.ts and apps/signer/src/venues.ts NEARRR_BUY_GAS.
pub const NEARRR_BUY_TGAS_170: u64 = 235;

pub fn chain_tgas_170() -> u64 {
    let act = ceiling::entry_tgas("GAS_PER_ACTION");
    let run = 3
        + act
        + 2 * (10 + act)
        + 80
        + 80
        + ceiling::entry_tgas("CHAIN_OVERHEAD_TGAS")
        + act
        + ceiling::gas_callback()
        + act;
    run + ceiling::gas_overhead() + 10
}

pub fn gas_by_receipt(r: &ExecutionFinalResult) -> Vec<(String, f64)> {
    r.receipt_outcomes()
        .iter()
        .map(|o| (o.executor_id.to_string(), o.gas_burnt.as_gas() as f64 / 1e12))
        .collect()
}

/// TA 1.7.0 C70-40: the row every builder-settle measure prints. A settle callback: TGas burnt at this build, at the
/// 2 MB gate, and `used`: the 2 MB burn + each outgoing transfer's execution fee (0.2232 TGas:
/// `action_receipt_creation` 108.059 + `transfer` 115.123 Ggas), which a receipt's prepaid gas covers but its burn
/// doesn't show. `margin` = 1 - used / budget: the 30% rule's number. Panics past the budget.
pub fn settle_gas_row(what: &str, r: &ExecutionFinalResult, event: &str, budget: f64, transfers: u32) -> f64 {
    let tag = format!("\"event\":\"{event}\"");
    let o =
        r.receipt_outcomes().iter().find(|o| o.logs.iter().any(|l| l.contains(&tag))).cloned().expect(event);
    let path = std::env::var("NT_ACCOUNT_WASM")
        .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm").into());
    let size = std::fs::metadata(path).unwrap().len();
    let burnt = o.gas_burnt.as_gas() as f64 / 1e12;
    let at_2mb = burnt + 2_000_000u64.saturating_sub(size) as f64 * 1_089_295.0 / 1e12;
    let used = at_2mb + f64::from(transfers) * 0.2232;
    println!(
        "GAS {what}: {burnt:.2} burnt, {at_2mb:.2} at 2 MB, {used:.2} used of {budget:.2} budget, margin {:.0}%",
        (1.0 - used / budget) * 100.0
    );
    assert!(used <= budget, "{what}: {used:.2} of {budget}");
    used
}

/// TA 1.7.0 WP10: a raw-RPC signer for TransactionV1 (a NEP-611 gas key's nonce lanes; near-workspaces signs V0
/// only; the builder is step 0's, tests/gas_key_step0.rs) and the helpers the gas-key sandbox tests share.
pub mod v1 {
    use base64::Engine;
    use near_crypto::{PublicKey as CPublicKey, SecretKey as CSecretKey};
    use near_primitives::hash::CryptoHash;
    use near_primitives::transaction::{
        Action, FunctionCallAction, NonceMode, SignedTransaction, Transaction, TransactionNonce,
        TransactionV0, TransactionV1,
    };
    use near_primitives::types::Balance;
    use serde_json::{json, Value};

    use crate::TGAS;

    pub struct Rpc(pub String);

    impl Rpc {
        pub async fn call(&self, method: &str, params: Value) -> anyhow::Result<Result<Value, Value>> {
            let body = json!({"jsonrpc": "2.0", "id": "wp10", "method": method, "params": params});
            let v: Value = reqwest::Client::new().post(&self.0).json(&body).send().await?.json().await?;
            Ok(match v.get("error") {
                Some(e) => Err(e.clone()),
                None if v["result"].get("error").is_some() => Err(v["result"].clone()),
                None => Ok(v["result"].clone()),
            })
        }

        pub async fn key(&self, id: &str, pk: &str) -> anyhow::Result<Result<Value, Value>> {
            self.call("query", json!({"request_type": "view_access_key", "finality": "optimistic", "account_id": id, "public_key": pk}))
                .await
        }

        pub async fn head(&self) -> anyhow::Result<CryptoHash> {
            let b = self
                .call("block", json!({"finality": "optimistic"}))
                .await?
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            b["header"]["hash"].as_str().unwrap().parse().map_err(|e| anyhow::anyhow!("block hash: {e}"))
        }

        /// The gas key's balance and its lanes' nonces.
        pub async fn gas_key(&self, id: &str, pk: &CPublicKey) -> anyhow::Result<(u128, Vec<u64>)> {
            let v =
                self.key(id, &pk.to_string()).await?.map_err(|e| anyhow::anyhow!("view_access_key: {e}"))?;
            let b = v["permission"]["GasKeyFunctionCall"]["balance"].as_str().unwrap().parse()?;
            let n = self
                .call(
                    "query",
                    json!({"request_type": "view_gas_key_nonces", "finality": "optimistic", "account_id": id,
                    "public_key": pk.to_string()}),
                )
                .await?
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            Ok((b, n["nonces"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap()).collect()))
        }

        /// Signs `actions` from `signer` (V1 on lane 0 for a gas key, V0 otherwise) and waits for the final outcome.
        pub async fn send(
            &self,
            signer: &str,
            sk: &CSecretKey,
            gas: bool,
            receiver: &str,
            actions: Vec<Action>,
        ) -> anyhow::Result<Value> {
            let (b64, _) = self.sign(signer, sk, gas, receiver, actions).await?;
            self.call("send_tx", json!({"signed_tx_base64": b64, "wait_until": "FINAL"}))
                .await?
                .map_err(|e| anyhow::anyhow!("send_tx refused: {e}"))
        }

        /// An outside funder's `TransferToGasKey` (V0, receiver `ta`): the platform's top-up service's shape
        /// (docs/money-flows/automation-gas.md R2). Since queue-contract Q9 no TA door funds a gas key, so this is
        /// how a test gives a gas key its float.
        pub async fn top_up(
            &self,
            funder: &near_workspaces::Account,
            ta: &str,
            pk: &CPublicKey,
            amount: u128,
        ) -> anyhow::Result<()> {
            let sk: CSecretKey = funder.secret_key().to_string().parse()?;
            let fund = Action::TransferToGasKey(Box::new(near_primitives::action::TransferToGasKeyAction {
                public_key: pk.clone(),
                deposit: Balance::from_yoctonear(amount),
            }));
            let r = self.send(funder.id().as_str(), &sk, false, ta, vec![fund]).await?;
            anyhow::ensure!(r["status"].get("Failure").is_none(), "top-up failed: {r}");
            Ok(())
        }

        /// Submits `actions` and returns at once with the tx hash (`broadcast_tx_async`).
        pub async fn submit(
            &self,
            signer: &str,
            sk: &CSecretKey,
            gas: bool,
            receiver: &str,
            actions: Vec<Action>,
        ) -> anyhow::Result<String> {
            let (b64, h) = self.sign(signer, sk, gas, receiver, actions).await?;
            self.call("broadcast_tx_async", json!([b64]))
                .await?
                .map_err(|e| anyhow::anyhow!("broadcast: {e}"))?;
            Ok(h)
        }

        /// A submitted tx's outcome once it reaches `wait` (INCLUDED, FINAL, ...).
        pub async fn outcome(&self, hash: &str, signer: &str, wait: &str) -> anyhow::Result<Value> {
            for _ in 0..100 {
                let r = self
                    .call("tx", json!({"tx_hash": hash, "sender_account_id": signer, "wait_until": wait}))
                    .await?;
                if let Ok(v) = r {
                    return Ok(v);
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            anyhow::bail!("tx {hash} never reached {wait}")
        }

        /// The signed tx (base64 borsh) and its hash.
        pub async fn sign(
            &self,
            signer: &str,
            sk: &CSecretKey,
            gas: bool,
            receiver: &str,
            actions: Vec<Action>,
        ) -> anyhow::Result<(String, String)> {
            let pk = sk.public_key();
            let nonce = if gas {
                self.gas_key(signer, &pk).await?.1[0] + 1
            } else {
                let v = self.key(signer, &pk.to_string()).await?.map_err(|e| anyhow::anyhow!("{e}"))?;
                v["nonce"].as_u64().unwrap() + 1
            };
            let (signer_id, receiver_id, block_hash) =
                (signer.parse()?, receiver.parse()?, self.head().await?);
            let tx = if gas {
                Transaction::V1(TransactionV1 {
                    signer_id,
                    public_key: pk,
                    nonce: TransactionNonce::from_nonce_and_index(nonce, 0),
                    receiver_id,
                    block_hash,
                    actions,
                    nonce_mode: NonceMode::Monotonic,
                })
            } else {
                Transaction::V0(TransactionV0 {
                    signer_id,
                    public_key: pk,
                    nonce,
                    receiver_id,
                    block_hash,
                    actions,
                })
            };
            let (h, _) = tx.get_hash_and_size();
            let stx = SignedTransaction::new(sk.sign(h.as_ref()), tx);
            Ok((base64::engine::general_purpose::STANDARD.encode(borsh::to_vec(&stx)?), h.to_string()))
        }
    }

    pub fn fire(order_id: u64, ops: &Value) -> Vec<Action> {
        vec![Action::FunctionCall(Box::new(FunctionCallAction {
            method_name: "execute_order".into(),
            args: json!({"order_id": order_id.to_string(), "ops": ops, "revision": "0"})
                .to_string()
                .into_bytes(),
            gas: near_primitives::gas::Gas::from_gas(300 * TGAS),
            deposit: Balance::from_yoctonear(0),
        }))]
    }

    /// The contract panic code of a final outcome, if any receipt failed with one.
    pub fn panic_code(r: &Value) -> Option<String> {
        let s = r.to_string();
        let i = s.find("Smart contract panicked: ")? + 25;
        Some(s[i..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect())
    }

    /// Each receipt's (executor, TGas burnt) of a raw RPC outcome.
    pub fn gas_of(r: &Value) -> Vec<(String, f64)> {
        r["receipts_outcome"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                let g = o["outcome"]["gas_burnt"].as_u64().unwrap_or(0) as f64 / 1e12;
                (o["outcome"]["executor_id"].as_str().unwrap_or("").to_string(), g)
            })
            .collect()
    }

    pub fn logs(r: &Value, event: &str) -> Vec<Value> {
        r["receipts_outcome"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|o| o["outcome"]["logs"].as_array().unwrap().iter())
            .filter_map(|l| l.as_str()?.strip_prefix("EVENT_JSON:"))
            .filter_map(|j| serde_json::from_str::<Value>(j).ok())
            .filter(|v| v["event"] == event)
            .map(|v| v["data"].clone())
            .collect()
    }

    /// The account's liquid NEAR: its balance less the storage it stakes (1e19 yocto a byte).
    pub async fn liquid(rpc: &Rpc, id: &str) -> anyhow::Result<u128> {
        let v = rpc
            .call("query", json!({"request_type": "view_account", "finality": "final", "account_id": id}))
            .await?
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let amount: u128 = v["amount"].as_str().unwrap().parse()?;
        Ok(amount - v["storage_usage"].as_u64().unwrap() as u128 * 10u128.pow(19))
    }

    pub fn wk(sk: &CSecretKey) -> near_workspaces::types::PublicKey {
        sk.public_key().to_string().parse().unwrap()
    }
}

/// TA 1.7.0 (card queue-contract, the gas-fit pass): an account's ceiling state for a callback's gas, written by
/// patch_state: its orders at `max_open_orders`' ceiling (1,024, copies of one order's records) and its 256 seen ids
/// of 64 B (STATE's `seen_orders`, read by every call and callback). Moved from v170_config.rs (C70-29), unchanged.
pub mod ceiling {
    use super::*;
    use near_workspaces::types::AccountDetailsPatch;

    /// `max_open_orders`' ceiling (platform limits) and MAX_SEEN_ORDERS (policy.rs).
    pub const ORDERS: u64 = 1_024;
    pub const SEEN: u64 = 256;
    /// The record prefixes an order can have: the order, its legs, its max_out, its leg-2 rate, its builder.
    pub const ORDER_RECS: [&[u8]; 5] = [b"o", b"ov", b"om", b"rr", b"ob"];

    /// GAS_CALLBACK of the TA under test, TGas: contracts/ta-chain-gas.json's "1.7.0" entry (pinned to lib.rs by the
    /// TA crate's tests/chain_gas_file.rs), or NT_GAS_CALLBACK for another build's wasm (NT_ACCOUNT_WASM; a red run
    /// on dc8a88645 sets 10).
    pub fn gas_callback() -> u64 {
        entry_tgas("GAS_CALLBACK")
    }

    /// A trading-account constant in TGas, from the source this suite runs against: `<vis> const <name>: u64 = <n> *
    /// TGAS;`, `= TGAS;` or `= <n>;` (a flat TGas count) in `file` under src/ (`vis` "" for a private one).
    pub fn src_tgas(file: &str, vis: &str, name: &str) -> u64 {
        let p = format!("{}/../trading-account/src/{file}", env!("CARGO_MANIFEST_DIR"));
        let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
        let pre = if vis.is_empty() {
            format!("const {name}: u64 = ")
        } else {
            format!("{vis} const {name}: u64 = ")
        };
        let hits: Vec<&str> = src.lines().filter_map(|l| l.strip_prefix(&pre)?.strip_suffix(';')).collect();
        assert_eq!(hits.len(), 1, "{name} in {file}: {hits:?}");
        match hits[0].strip_suffix(" * TGAS") {
            Some(n) => n.parse().unwrap_or_else(|e| panic!("{name}: {e}")),
            None if hits[0] == "TGAS" => 1,
            None => hits[0].parse().unwrap_or_else(|e| panic!("{name} = {}: {e}", hits[0])),
        }
    }

    /// B2 (C70-42): the own term of a lib.rs budget written `<own> + <the gas it forwards>` (GAS_SELL_FEE_CB,
    /// GAS_SHARDS_SOLD_CB), read from the source so a row never pins a stale term.
    pub fn src_own(name: &str) -> u64 {
        let p = format!("{}/../trading-account/src/lib.rs", env!("CARGO_MANIFEST_DIR"));
        let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
        let pre = [format!("const {name}: u64 = "), format!("pub const {name}: u64 = ")];
        let hits: Vec<&str> =
            src.lines().filter_map(|l| pre.iter().find_map(|p| l.strip_prefix(p.as_str()))).collect();
        assert_eq!(hits.len(), 1, "{name} in lib.rs: {hits:?}");
        let own = hits[0].split(" + ").next().unwrap_or_default();
        own.parse().unwrap_or_else(|e| panic!("{name} = {}: {e}", hits[0]))
    }

    /// B2 (card queue-contract C70-42, CTO 26 Nov): a `cb_gas(BURN + CB_MARGIN)` callback held to the WP5b rule: its
    /// own burn (loading at this build excluded) + loading at 2.0 MB at most half of loading at 2.0 MB + BURN + 2.
    /// Prints the row (`B2 TABLE`); returns the failure line when short, with the rule's BURN ceil(2 x burn - loading
    /// - 2).
    pub fn two_x_burn(what: &str, own: f64, (file, vis, name): (&str, &str, &str)) -> Option<String> {
        let load = (35_445_963.0 + 1_089_295.0 * 2_000_000.0) / 1e12;
        let b = src_tgas(file, vis, name);
        let (at, budget) = (own + load, load + (b + 2) as f64);
        let rule = (2.0 * at - load - 2.0).ceil() as u64;
        let meets = at <= budget / 2.0;
        println!(
            "B2 TABLE {what} | {at:.3} | {at:.3} | {budget:.3} (half {:.3}) | {name} {b} | {rule} | {}",
            budget / 2.0,
            if meets { "yes" } else { "NO" }
        );
        (!meets).then(|| format!("{what}: {at:.3} > half of {budget:.3} ({name} {b}, its rule {rule})"))
    }

    /// `key` (TGas) of contracts/ta-chain-gas.json's "1.7.0" entry, the one every client that attaches gas reads
    /// (X70-38; pinned to the TA by its tests/chain_gas_file.rs), or NT_<key> for another build's wasm
    /// (NT_ACCOUNT_WASM).
    pub fn entry_tgas(key: &str) -> u64 {
        if let Ok(v) = std::env::var(format!("NT_{key}")) {
            return v.parse().unwrap_or_else(|_| panic!("NT_{key}"));
        }
        let f: Value =
            serde_json::from_str(include_str!("../../ta-chain-gas.json")).expect("ta-chain-gas.json");
        f["1.7.0"][key].as_u64().unwrap_or_else(|| panic!("1.7.0 {key}"))
    }

    /// The executor's margin over a run (TaChainGas.executeMargin, the entry's `_doc`: "the clients attach the run
    /// budget + GAS_OVERHEAD + 10") and its fire attach (services/executor/src/chain.ts executeOrderGas: the run +
    /// the margin, at most MAX_TX_GAS_TGAS).
    fn execute_order_gas(run: u64) -> u64 {
        (run + gas_overhead() + 10).min(entry_tgas("MAX_TX_GAS_TGAS"))
    }

    /// TGas the executor attaches to a relayer fire of `ops` (executor.ts executeOrderGas on the order's gas budget +
    /// dcl_gate_tgas when DCL non-wNEAR StorageDeposit < MAX_STORAGE_DEPOSIT + gateExtraTgas when `gated`):
    /// `run_tgas` + dcl_gate_tgas + gate_max_tgas when `gated` (lib.rs run adds gate_extra & dcl_gate_gas), then margin.
    pub fn fire_tgas(ops: &Value, gated: bool) -> u64 {
        execute_order_gas(run_tgas(ops) + dcl_gate_tgas(ops) + if gated { gate_max_tgas() } else { 0 })
    }

    pub fn dcl_gate_tgas(ops: &Value) -> u64 {
        const MAX_SD: u128 = 12_500_000_000_000_000_000_000;
        let arr = ops.as_array().expect("ops");
        let mut reg: std::collections::HashMap<&str, u128> = std::collections::HashMap::new();
        for op in arr {
            if let Some(sd) = op.get("StorageDeposit") {
                if let (Some(t), Some(a)) =
                    (sd["token"].as_str(), sd["amount"].as_str().and_then(|s| s.parse::<u128>().ok()))
                {
                    let e = reg.entry(t).or_insert(0);
                    *e = (*e).max(a);
                }
            }
        }
        let dcl_msg_out = |m: &str| -> Option<String> {
            let v: Value = serde_json::from_str(m).ok()?;
            v.get("Swap")?.get("output_token")?.as_str().map(str::to_string)
        };
        let mut dcl_outs: Vec<String> = vec![];
        let mut push_out = |t: String| {
            if t != "wrap.near"
                && reg.get(t.as_str()).copied().unwrap_or(0) < MAX_SD
                && !dcl_outs.contains(&t)
            {
                dcl_outs.push(t);
            }
        };
        for op in arr {
            if let Some(ft) = op.get("FtTransferCall") {
                if let Some(t) = ft["msg"].as_str().and_then(dcl_msg_out) {
                    push_out(t);
                }
            } else if let Some(ch) = op.get("Chain") {
                for l in [&ch["leg1"], &ch["leg2"]] {
                    if let Some(ft) = l.get("FtTransferCall") {
                        if let Some(t) = ft["msg"].as_str().and_then(dcl_msg_out) {
                            push_out(t);
                        }
                    } else if l.get("DclSwap").is_some() && l == &ch["leg1"] {
                        if let Some(t) = ch["q"].as_str() {
                            push_out(t.to_string());
                        }
                    }
                }
            }
        }
        if dcl_outs.is_empty() {
            0
        } else {
            let act = entry_tgas("GAS_PER_ACTION");
            (dcl_outs.len() as u64) * (src_tgas("lib.rs", "", "GAS_VIEW") + act) + gas_callback() + 2 * act
        }
    }

    pub fn cont_dcl_gate_tgas(ops: &Value) -> u64 {
        const MAX_SD: u128 = 12_500_000_000_000_000_000_000;
        let arr = ops.as_array().expect("ops");
        let Some(out) = arr.last().and_then(|o| o.get("FtTransferCall")).and_then(|ft| {
            let v: Value = serde_json::from_str(ft["msg"].as_str()?).ok()?;
            v.get("Swap")?.get("output_token")?.as_str().map(str::to_string)
        }) else {
            return 0;
        };
        if out == "wrap.near" {
            return 0;
        }
        let sd_amt = arr
            .iter()
            .filter_map(|o| o.get("StorageDeposit"))
            .filter(|sd| sd["token"].as_str() == Some(out.as_str()))
            .filter_map(|sd| sd["amount"].as_str()?.parse::<u128>().ok())
            .max()
            .unwrap_or(0);
        if sd_amt < MAX_SD {
            entry_tgas("GAS_CHAIN_VIEW") + entry_tgas("GAS_CHAIN_CB") + 2 * entry_tgas("GAS_ACTION")
        } else {
            0
        }
    }

    /// The gate the executor sizes every gated fire at (card queue-contract W27, CTO ruling B; @nt/facts
    /// TaChainGas.gateExtraMax 49): venues/tax.rs gate_extra (the template's view gas + GAS_TAX_GATE_CB + 2 x
    /// GAS_PER_ACTION) at the most view gas the TA applies, platform/model.rs TAX_VIEW_GAS_MAX: the entry's
    /// GATE_EXTRA_TGAS (the view at GAS_TAX_VIEW) with its view raised to that max, both read from the TA's source.
    pub fn gate_max_tgas() -> u64 {
        let tax = include_str!("../../trading-account/src/venues/tax.rs");
        let model = include_str!("../../trading-account/src/platform/model.rs");
        entry_tgas("GATE_EXTRA_TGAS") - src_const(tax, "GAS_TAX_VIEW") + src_const(model, "TAX_VIEW_GAS_MAX")
    }

    /// The literal value of `pub const {name}: u64 = <n>;` in the TA's source `src` (a constant the gas entry doesn't
    /// carry).
    fn src_const(src: &str, name: &str) -> u64 {
        let at = format!("pub const {name}: ");
        let line = src.lines().find(|l| l.starts_with(&at)).unwrap_or_else(|| panic!("no {name}"));
        let n = line.split('=').nth(1).unwrap_or_default().trim().trim_end_matches(';');
        n.parse().unwrap_or_else(|_| panic!("{name}: {n}"))
    }

    /// TGas a client attaches to a device `execute` of `ops` (packages/trade, apps/signer: the run + the entry's
    /// executeMargin, GAS_OVERHEAD + 10, at most MAX_TX_GAS_TGAS): `fire_tgas` without a gate.
    pub fn client_tgas(ops: &Value) -> u64 {
        execute_order_gas(run_tgas(ops))
    }

    /// `client_tgas` for `ops` whose curve op plans `extra` calls beyond its first (lib.rs:1497-1499: one
    /// GAS_PER_ACTION each; packages/trade ops.ts mapCurveRoute counts them): a Kelytra setup trade 2, a Kelytra buy
    /// 1. `run_tgas` reads no venue, so the row names its own.
    pub fn client_tgas_calls(ops: &Value, extra: u64) -> u64 {
        execute_order_gas(run_tgas(ops) + extra * entry_tgas("GAS_PER_ACTION"))
    }

    /// TGas a device `execute` of `ops` needs exactly, no margin: `run_tgas` + GAS_OVERHEAD, the least prepaid
    /// check_gas admits (policy.rs `check_gas`; no fee hop, builder, gate or U1 unwrap: an IntentsSwap or a Chain
    /// carries its own settle, lib.rs `run` step 4). At it the execute's sweep closes only the room a new route needs
    /// (`listing_need`, lib.rs `run` step 6). The clients attach 10 more (the entry's `_doc`), which the sweep may spend.
    pub fn exec_tgas(ops: &Value) -> u64 {
        run_tgas(ops) + gas_overhead()
    }

    /// The run the TA's check_gas counts for `ops` (lib.rs `run` step 4): each op's gas + GAS_PER_ACTION (a
    /// StorageDeposit GAS_STORAGE_DEPOSIT 10, a NearDeposit GAS_NEAR_DEPOSIT 3, a NearWithdraw GAS_NEAR_WITHDRAW 10, a
    /// PlachRegisterAssets GAS_REGISTER_ASSETS 5: lib.rs:43-46, not in the entry; a swap (FtTransferCall,
    /// PlachDepositNear) or a CurveBuy its declared gas; a Chain its legs + CHAIN_OVERHEAD_TGAS,
    /// an IntentsFund leg 2 GAS_FUND, chain/mod.rs `check_chain` rule 6; an IntentsSwap GAS_VERIFIER + GAS_CHAIN_CB +
    /// GAS_ACTION = GAS_FUND, lib.rs `run`), the swap's callback GAS_CALLBACK + GAS_PER_ACTION once (an IntentsSwap
    /// and a Chain set the swap too). Panics on an op it doesn't price.
    pub fn run_tgas(ops: &Value) -> u64 {
        let act = entry_tgas("GAS_PER_ACTION");
        let gas = |v: &Value| -> u64 {
            v["gas"].as_str().and_then(|s| s.parse::<u64>().ok()).expect("a swap's gas") / TGAS
        };
        // a leg's gas as check_chain counts it (chain/mod.rs `leg_info`): a swap leg its declared gas (FtTransferCall,
        // ShardsBuy, PlachSwap, PlachDepositNear), a Shards sell leg its declared gas + its withdraw_quote of Q
        // (GAS_SHARDS_Q_WITHDRAW, chain/mod.rs:79, :543; packages/trade chain.ts CHAIN_SHARDS_WITHDRAW_GAS), a 1Click
        // leg 2 GAS_FUND; a curve leg is not priced
        let leg = |l: &Value| {
            if l.get("IntentsFund").is_some() {
                return entry_tgas("GAS_FUND");
            }
            if let Some(s) = l.get("ShardsSell") {
                let chain = include_str!("../../trading-account/src/chain/mod.rs");
                return gas(s) + src_const(chain, "GAS_SHARDS_Q_WITHDRAW");
            }
            ["FtTransferCall", "ShardsBuy", "PlachSwap", "PlachDepositNear"]
                .iter()
                .find_map(|k| l.get(*k))
                .map(gas)
                .unwrap_or_else(|| panic!("run_tgas: a Chain leg it doesn't price: {l}"))
        };
        let (mut run, mut swap) = (0, false);
        for op in ops.as_array().expect("ops") {
            let (k, v) = op.as_object().and_then(|o| o.iter().next()).expect("an op");
            run += act
                + match k.as_str() {
                    "StorageDeposit" => 10,
                    "NearDeposit" => 3,
                    "NearWithdraw" => 10,
                    // GAS_REGISTER_ASSETS (lib.rs:46)
                    "PlachRegisterAssets" => 5,
                    "FtTransferCall" | "CurveBuy" | "PlachDepositNear" => {
                        swap = true;
                        gas(v)
                    }
                    "Chain" => {
                        swap = true;
                        leg(&v["leg1"]) + leg(&v["leg2"]) + entry_tgas("CHAIN_OVERHEAD_TGAS")
                    }
                    "IntentsSwap" => {
                        swap = true;
                        entry_tgas("GAS_FUND")
                    }
                    k => panic!("run_tgas: an op it doesn't price: {k}"),
                };
        }
        if swap {
            run += gas_callback() + act;
        }
        run
    }

    /// TGas the executor attaches to a continuation's pull + swap `swap` (an FtTransferCall op; no output
    /// registration, no unwrap): executeOrderGas on @nt/trade continuationGasTgas(ta, "pull", swap)
    /// (services/executor/src/continuation.ts:328): GAS_VERIFIER (GAS_FUND − GAS_CHAIN_CB − GAS_ACTION, the entry's
    /// `_doc`) + on_cont_pulled's GAS_CHAIN_CB + the leg + on_cont_swapped's GAS_CHAIN_CB + 2 × GAS_ACTION.
    pub fn cont_pull_tgas(swap: &Value) -> u64 {
        let (cb, act) = (entry_tgas("GAS_CHAIN_CB"), entry_tgas("GAS_ACTION"));
        let verifier = entry_tgas("GAS_FUND") - cb - act;
        let g = swap["FtTransferCall"]["gas"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .expect("the swap's gas");
        execute_order_gas(verifier + cb + g / TGAS + cb + 2 * act)
    }

    /// TGas the executor attaches to a 1Click buy's refund pull of its wNEAR origin: executeOrderGas on @nt/trade
    /// continuationGasTgas(ta, "refund", undefined, false, true) (services/executor/src/continuation.ts:247-253,
    /// packages/trade/src/route-exec.ts:413-430): GAS_CHAIN_VIEW + on_cont_refund_check's GAS_CHAIN_CB + GAS_VERIFIER +
    /// on_cont_pulled's GAS_CHAIN_CB + GAS_CONT_UNWRAP + 2 × GAS_ACTION. With AUTO_UNWRAP on, the TA's own need
    /// (chain/exec.rs `need` for ContStep::PullRefund) + GAS_OVERHEAD is the same number: its 2 × GAS_ACTION is the
    /// margin's 10.
    pub fn cont_refund_tgas() -> u64 {
        let (cb, act) = (entry_tgas("GAS_CHAIN_CB"), entry_tgas("GAS_ACTION"));
        let verifier = entry_tgas("GAS_FUND") - cb - act;
        let own = cb + entry_tgas("GAS_CONT_UNWRAP");
        execute_order_gas(entry_tgas("GAS_CHAIN_VIEW") + cb + verifier + own + 2 * act)
    }

    /// execute's GAS_OVERHEAD of the TA under test, TGas (check_gas keeps it): contracts/ta-chain-gas.json's "1.7.0"
    /// entry (pinned to policy.rs by the TA crate's tests/chain_gas_file.rs; W24: 28, 19 at WP5b Q-E), or NT_GAS_OVERHEAD for
    /// another build's wasm (NT_ACCOUNT_WASM; a 1.6.0-era build sets 15).
    pub fn gas_overhead() -> u64 {
        entry_tgas("GAS_OVERHEAD")
    }

    pub fn rec_key(p: &[u8], id: u64) -> Vec<u8> {
        [p, &id.to_le_bytes()[..]].concat()
    }

    /// The raw record `k` of `acc` (None: absent). The node refuses any state view of an account whose
    /// `storage_usage` is past 50 kB, whatever the prefix; so past it, `storage_usage` reads 0 for the view and is
    /// written back right after (patch_state; no receipt runs in between).
    pub async fn raw_record(w: &Worker<Sandbox>, acc: &AccountId, k: &[u8]) -> Result<Option<Vec<u8>>> {
        let used = w.view_account(acc).await?.storage_usage;
        let set = |n: u64| {
            w.patch(acc)
                .account_from_current(move |a| {
                    let mut p = AccountDetailsPatch::from(a);
                    p.storage_usage = Some(n);
                    p
                })
                .transact()
        };
        let big = used > 40_000;
        if big {
            set(0).await?;
        }
        let v = w.view_state(acc).prefix(k).await.map(|st| st.get(k).cloned());
        if big {
            set(used).await?;
        }
        Ok(v?)
    }

    /// Raises `acc`'s `storage_usage` by `bytes`: patched records don't count in it, and without the room a later
    /// removal underflows it and the node stops (InconsistentState). The account's balance must stake it.
    pub async fn usage_room(w: &Worker<Sandbox>, acc: &AccountId, bytes: u64) -> Result<()> {
        w.patch(acc)
            .account_from_current(move |a| {
                let used = a.storage_usage;
                let mut p = AccountDetailsPatch::from(a);
                p.storage_usage = Some(used + bytes);
                p
            })
            .transact()
            .await?;
        Ok(())
    }

    /// Order `id`'s records under `ORDER_RECS` that exist, each read by its own key.
    pub async fn order_records(
        w: &Worker<Sandbox>,
        acc: &AccountId,
        id: u64,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut out = vec![];
        for p in ORDER_RECS {
            if let Some(v) = raw_record(w, acc, &rec_key(p, id)).await? {
                out.push((p.to_vec(), v));
            }
        }
        anyhow::ensure!(out.iter().any(|(p, _)| p == b"o"), "order {id}: no record");
        Ok(out)
    }

    /// Writes `recs` (one order's records) under `n` new ids from the counter on, listed in `oi` after the stored
    /// ones with expiry `exp`, and moves the counter past them (the index and the counter last), its bytes staked
    /// (`usage_room`, 40 B a record as the runtime counts, and the index's growth). A builder record (`ob`) lists
    /// each copy in `obi` too where the build keeps that list (dc8a88645's; the gas-fit head keeps none, and its
    /// account never holds one).
    pub async fn inject(
        w: &Worker<Sandbox>,
        acc: &AccountId,
        recs: &[(Vec<u8>, Vec<u8>)],
        n: u64,
        exp: u64,
    ) -> Result<()> {
        let next =
            raw_record(w, acc, b"on").await?.map_or(1, |b| u64::from_le_bytes(b[..8].try_into().unwrap()));
        let mut oi: Vec<(u64, u64)> =
            raw_record(w, acc, b"oi").await?.map(|b| borsh::from_slice(&b).unwrap()).unwrap_or_default();
        let mut kv: Vec<(Vec<u8>, Vec<u8>)> = vec![];
        for id in next..next + n {
            kv.extend(recs.iter().map(|(p, v)| (rec_key(p, id), v.clone())));
            oi.push((id, exp));
        }
        let mut bytes = kv.iter().map(|(k, v)| (k.len() + v.len() + 40) as u64).sum::<u64>() + 16 * n;
        if let (true, Some(obi)) = (recs.iter().any(|(p, _)| p == b"ob"), raw_record(w, acc, b"obi").await?) {
            let mut obi: Vec<u64> = borsh::from_slice(&obi)?;
            obi.extend(next..next + n);
            bytes += 8 * n;
            kv.push((b"obi".to_vec(), borsh::to_vec(&obi)?));
        }
        kv.push((b"oi".to_vec(), borsh::to_vec(&oi)?));
        kv.push((b"on".to_vec(), (next + n).to_le_bytes().to_vec()));
        usage_room(w, acc, bytes).await?;
        // the sandbox RPC refuses a large patch (413): 128 records at a time
        for c in kv.chunks(128) {
            w.patch(acc).states(c.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))).transact().await?;
        }
        Ok(())
    }

    /// The account at `ORDERS` stored orders: copies of order `id`'s records (expiring at `exp`) fill the index up
    /// (`inject`).
    pub async fn orders_full(w: &Worker<Sandbox>, acc: &AccountId, id: u64, exp: u64) -> Result<()> {
        let recs = order_records(w, acc, id).await?;
        let have: Vec<(u64, u64)> =
            raw_record(w, acc, b"oi").await?.map(|b| borsh::from_slice(&b).unwrap()).unwrap_or_default();
        inject(w, acc, &recs, ORDERS.saturating_sub(have.len() as u64), exp).await
    }

    fn borsh_str(v: &mut Vec<u8>, s: &str) {
        v.extend((s.len() as u32).to_le_bytes());
        v.extend(s.as_bytes());
    }

    /// Whether STATE's last field (`seen_orders`, a borsh `Vec<(String, u64)>`) can start at `at`: from there it
    /// decodes as entries (none, or at least one) that end exactly at the end.
    fn seen_at(raw: &[u8], at: usize) -> bool {
        let u32_at = |p: usize| raw.get(p..p + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
        let Some(n) = u32_at(at).filter(|n| *n <= 256) else { return false };
        if n == 0 {
            // an account that never ran a signed `execute` has none (f8dd842b6)
            return at + 4 == raw.len();
        }
        let mut p = at + 4;
        for _ in 0..n {
            let Some(l) = u32_at(p).filter(|l| (1..=64).contains(l)) else { return false };
            p += 4 + l + 8;
        }
        p == raw.len()
    }

    /// WP10 n2's state: `acc`'s `seen_orders` (STATE's last field, read by every call and callback) at
    /// MAX_SEEN_ORDERS (policy.rs: 256 ids of MAX_ORDER_ID_LEN, 64 B), the first expired; the rest of STATE as it
    /// is.
    pub async fn seen_full(w: &Worker<Sandbox>, acc: &AccountId) -> Result<()> {
        // a transact returns before its gas refund lands (broadcast_tx_commit waits for the non-refund receipts
        // only); the account patch below reads the balance then writes it back, so a refund landing in between was
        // lost (B5: each try of a per-try search lost its prepaid, and a drained account ran out, NotEnoughBalance)
        w.fast_forward(3).await?;
        let raw = raw_record(w, acc, b"STATE").await?.expect("STATE");
        let at: Vec<usize> = (0..raw.len()).filter(|a| seen_at(&raw, *a)).collect();
        assert_eq!(at.len(), 1, "STATE layout: seen_orders at {at:?} of {}", raw.len());
        let now = w.view_block().await?.timestamp();
        let mut s = raw[..at[0]].to_vec();
        s.extend((SEEN as u32).to_le_bytes());
        for i in 0..SEEN {
            borsh_str(&mut s, &format!("s{i:063}"));
            s.extend(if i == 0 { 0 } else { now + 10 * 3_600_000_000_000 }.to_le_bytes());
        }
        usage_room(w, acc, (s.len() - raw.len()) as u64).await?;
        w.patch_state(acc, b"STATE", &s).await?;
        // sandbox_patch_state applies on the next block; advance once so an immediate execute never reads stale STATE
        w.fast_forward(1).await?;
        Ok(())
    }

    /// B2 (C70-42): the send fees (TGas) a receipt burns for one function call it schedules (receipt creation + the
    /// call's base; its bytes and a data dependency left in the burn, so a net built on it errs high), to itself and
    /// to another account, from the node's EXPERIMENTAL_protocol_config.
    pub async fn call_send_fees(env: &Env) -> Result<(f64, f64)> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_protocol_config", "params": {"finality": "final"}});
        let v: Value =
            reqwest::Client::new().post(env.worker.rpc_addr()).json(&body).send().await?.json().await?;
        let tc = &v["result"]["runtime_config"]["transaction_costs"];
        let fee = |x: &Value| x.as_u64().unwrap_or_else(|| panic!("fee {x}")) as f64 / 1e12;
        let (rc, fc) =
            (&tc["action_receipt_creation_config"], &tc["action_creation_config"]["function_call_cost"]);
        println!("B2 send fees: receipt {rc}, function call {fc}");
        Ok((fee(&rc["send_sir"]) + fee(&fc["send_sir"]), fee(&rc["send_not_sir"]) + fee(&fc["send_not_sir"])))
    }

    /// B2: the worst burn (TGas, loading at 2.0 MB) of `method`'s receipts on `acc` in `r`.
    pub async fn cb_at_2mb(
        env: &Env,
        r: &ExecutionFinalResult,
        sender: &AccountId,
        acc: &AccountId,
        method: &str,
    ) -> Result<f64> {
        let b = pages::receipt_gas(env, r, sender)
            .await?
            .into_iter()
            .filter(|(to, m, ..)| to == acc.as_str() && m == method)
            .map(|x| x.3 + load_to_2mb())
            .fold(f64::NAN, f64::max);
        assert!(!b.is_nan(), "{method} never ran on {acc}");
        Ok(b)
    }

    /// B2 (C70-42, CTO 26 Nov): a callback whose own budget is a flat TGas term (loading inside) held to the WP5b
    /// rule: `net` (its burn at 2.0 MB less the send fees a schedule constant reserves) at most half of `own`. Prints
    /// the row (`B2 TABLE`); returns the failure line when short, with the rule's own term ceil(2 x net).
    pub fn two_x_own(what: &str, (at, net): (f64, f64), own: u64, name: &str) -> Option<String> {
        let rule = (2.0 * net).ceil() as u64;
        let meets = net <= own as f64 / 2.0;
        println!(
            "B2 TABLE {what} | {at:.3} | {net:.3} | {own} (half {:.1}) | {name} {own} | {rule} | {}",
            own as f64 / 2.0,
            if meets { "yes" } else { "NO" }
        );
        (!meets).then(|| format!("{what}: {net:.3} > half of {own} ({name}, its rule {rule})"))
    }

    /// B2 (C70-42): `acc`'s `seen_orders` emptied, the rest of STATE as it is: a row measured at `seen_full` hands a
    /// suite whose later executes need seen-id room back its state.
    pub async fn seen_clear(w: &Worker<Sandbox>, acc: &AccountId) -> Result<()> {
        let raw = raw_record(w, acc, b"STATE").await?.expect("STATE");
        let at: Vec<usize> = (0..raw.len()).filter(|a| seen_at(&raw, *a)).collect();
        assert_eq!(at.len(), 1, "STATE layout: seen_orders at {at:?} of {}", raw.len());
        let mut s = raw[..at[0]].to_vec();
        s.extend(0u32.to_le_bytes());
        w.patch_state(acc, b"STATE", &s).await?;
        Ok(())
    }

    /// A callback's gas at 2 MB: the receipt that logged `event`'s burn (the `nth` such receipt), loading at this
    /// build's size swapped for loading at WASM_MAX_BYTES (1,089,295 gas a byte, protocol 86), + `transfers`
    /// execution fees of the transfers it sends (0.2232 TGas each; `settle_gas_row`). (burnt, used at 2 MB).
    pub fn used_at_2mb(r: &ExecutionFinalResult, event: &str, nth: usize, transfers: u32) -> (f64, f64) {
        let tag = format!("\"event\":\"{event}\"");
        let o = r
            .receipt_outcomes()
            .iter()
            .filter(|o| o.logs.iter().any(|l| l.contains(&tag)))
            .nth(nth)
            .cloned()
            .unwrap_or_else(|| panic!("no receipt {nth} logging {event}"));
        let burnt = o.gas_burnt.as_gas() as f64 / 1e12;
        (burnt, burnt + load_to_2mb() + f64::from(transfers) * 0.2232)
    }

    /// A receipt `acc` ran in a transaction (EXPERIMENTAL_tx_status): its method, the gas it was given and burnt
    /// (TGas), its logs.
    #[derive(Clone, Debug)]
    pub struct Call {
        pub method: String,
        pub prepaid: f64,
        pub burnt: f64,
        pub logs: Vec<String>,
    }

    impl Call {
        /// (burnt, used at 2 MB) with `transfers` outgoing transfers' execution fees (`used_at_2mb`).
        pub fn at_2mb(&self, transfers: u32) -> (f64, f64) {
            (self.burnt, self.burnt + load_to_2mb() + f64::from(transfers) * 0.2232)
        }
        /// The transfers a settle sent: our fee and the builder's, from its `settled` event (0 without one).
        pub fn settle_transfers(&self) -> u32 {
            let Some(d) = self.logs.iter().find_map(|l| {
                let v: Value = serde_json::from_str(l.strip_prefix("EVENT_JSON:")?).ok()?;
                (v["event"] == "settled").then(|| v["data"].clone())
            }) else {
                return 0;
            };
            ["fee", "builder_fee"].iter().filter(|k| d[**k].as_str().is_some_and(|x| x != "0")).count() as u32
        }
    }

    /// Every receipt `acc` ran in `r` (signed by `signer`), in order.
    pub async fn calls_on(
        w: &Worker<Sandbox>,
        r: &ExecutionFinalResult,
        signer: &AccountId,
        acc: &AccountId,
    ) -> Result<Vec<Call>> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
            "params": {"tx_hash": r.outcome().transaction_hash.to_string(), "sender_account_id": signer,
                "wait_until": "FINAL"}});
        let v: Value = reqwest::Client::new().post(w.rpc_addr()).json(&body).send().await?.json().await?;
        let st = v.get("result").cloned().ok_or_else(|| anyhow!("bad rpc: {v}"))?;
        let outcomes = st["receipts_outcome"].as_array().cloned().unwrap_or_default();
        let mut rcs = st["receipts"].as_array().cloned().unwrap_or_default();
        // a transaction an account sends to itself (its device or relayer key) runs as a local receipt, which the node
        // never stores, so `receipts` leaves it out: its id is the transaction outcome's first receipt, its actions the
        // transaction's
        let tx = &st["transaction"];
        if let Some(id) = st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str() {
            if tx["receiver_id"] == json!(acc) && !rcs.iter().any(|rc| rc["receipt_id"] == id) {
                rcs.insert(
                    0,
                    json!({"receiver_id": acc, "receipt_id": id, "receipt": {"Action": {"actions": tx["actions"]}}}),
                );
            }
        }
        let mut out = vec![];
        for rc in rcs {
            if rc["receiver_id"] != json!(acc) {
                continue;
            }
            let Some(fc) = rc["receipt"]["Action"]["actions"]
                .as_array()
                .and_then(|a| a.iter().find_map(|x| x.get("FunctionCall").cloned()))
            else {
                continue;
            };
            let o = outcomes.iter().find(|o| o["id"] == rc["receipt_id"]).expect("its outcome");
            out.push(Call {
                method: fc["method_name"].as_str().unwrap_or("").to_string(),
                prepaid: fc["gas"].as_u64().or_else(|| fc["gas"].as_str()?.parse().ok()).expect("its gas")
                    as f64
                    / 1e12,
                burnt: o["outcome"]["gas_burnt"].as_u64().unwrap_or(0) as f64 / 1e12,
                logs: o["outcome"]["logs"]
                    .as_array()
                    .map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default(),
            });
        }
        Ok(out)
    }

    /// The methods `acc` ran in `r` (signed by `signer`), in order: every FunctionCall action of each receipt. W31: the
    /// TA batches its calls to one receiver into one receipt (wrap.storage_deposit + near_deposit, plach.storage_deposit
    /// + register_assets + deposit_near), and `calls_on` names a receipt by its first action only.
    pub async fn methods_on(
        w: &Worker<Sandbox>,
        r: &ExecutionFinalResult,
        signer: &AccountId,
        acc: &AccountId,
    ) -> Result<Vec<String>> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "EXPERIMENTAL_tx_status",
            "params": {"tx_hash": r.outcome().transaction_hash.to_string(), "sender_account_id": signer,
                "wait_until": "FINAL"}});
        let v: Value = reqwest::Client::new().post(w.rpc_addr()).json(&body).send().await?.json().await?;
        let st = v.get("result").cloned().ok_or_else(|| anyhow!("bad rpc: {v}"))?;
        let mut rcs = st["receipts"].as_array().cloned().unwrap_or_default();
        // a transaction the account sends to itself runs as a local receipt the node never stores (as `calls_on`)
        if let Some(id) = st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str() {
            if st["transaction"]["receiver_id"] == json!(acc) && !rcs.iter().any(|rc| rc["receipt_id"] == id)
            {
                rcs.insert(0, json!({"receiver_id": acc, "receipt": {"Action": {"actions": st["transaction"]["actions"]}}}));
            }
        }
        Ok(rcs
            .iter()
            .filter(|rc| rc["receiver_id"] == json!(acc))
            .flat_map(|rc| rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default())
            .filter_map(|a| a["FunctionCall"]["method_name"].as_str().map(String::from))
            .collect())
    }

    /// TGas the loading of a 2,000,000 B wasm costs above this build's.
    pub fn load_to_2mb() -> f64 {
        let path = std::env::var("NT_ACCOUNT_WASM")
            .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/../out/trading_account.wasm").into());
        let size = std::fs::metadata(path).unwrap().len();
        2_000_000u64.saturating_sub(size) as f64 * 1_089_295.0 / 1e12
    }

    /// One row of the gas-fit table: `GASFIT site | state | burnt | + loading to 2 MB | + transfer fees | used |
    /// budget | margin`. True when it holds the 30% rule (used <= 0.7 x budget).
    pub fn row(site: &str, state: &str, (burnt, used): (f64, f64), budget: f64) -> bool {
        let (load, margin) = (load_to_2mb(), (1.0 - used / budget) * 100.0);
        println!(
            "GASFIT {site} | {state} | {burnt:.3} | {load:.3} | {:.3} | {used:.3} | {budget} | {margin:.1}%",
            used - burnt - load
        );
        used <= 0.7 * budget
    }
}

/// C70-77 + C70-44 (factory 1.4.0, trading-account 1.7.0; docs/contracts/ta-170-config-pages.md §1): the paged
/// config read in the sandbox. A sync asks `get_platform_pages({pages})` and refuses a read carrying a page it didn't
/// ask (`bad_read`); a page it asked and the read leaves out is unread, not its default. So the mock factory answers
/// each ask with exactly the pages asked: its one view returns the value stored under its raw arguments.
pub mod pages {
    use super::*;
    use std::collections::BTreeMap;

    /// The 20 pages by name: a text, or `null` (no such page).
    pub type Pages = BTreeMap<String, Option<String>>;

    /// trading-account `model::PAGES`: the 20 pages it reads, in its compiled order (the order `start_sync` names
    /// them in, so an ask's arguments are one text).
    pub const PAGES: [&str; 20] = [
        "venues",
        "venues:0",
        "venues:1",
        "venues:2",
        "venues:3",
        "venues:4",
        "venues:5",
        "venues:6",
        "venues:7",
        "taxed",
        "limits",
        "features",
        "fee",
        "oneclick",
        "home",
        "cosign",
        "relayer:0",
        "relayer:1",
        "relayer:2",
        "relayer:3",
    ];
    /// Overlay indices per `venues:k` page; relayer addition slots per `relayer:k` page, after the 32 compiled.
    pub const OVERLAY_PAGE_IDX: u64 = 28;
    pub const RELAYER_PAGE_SLOTS: u64 = 56;
    pub const COMPILED_KEY_SLOTS: u64 = 32;
    /// R, P, N_INIT, INIT_BYTES (factory `platform.rs`, trading-account `parse.rs`) and `MAX_PC_BYTES`.
    pub const MAX_RESTRICT_BYTES: usize = 16 * 1_024;
    pub const MAX_PAGE_BYTES: usize = 12 * 1_024;
    pub const N_INIT: usize = 8 * 1_024;
    /// K_INIT 1 (doc §A.2 a): R, N_INIT, one additive page and the envelope (factory `INIT_ENVELOPE` 384).
    pub const INIT_BYTES: usize = MAX_RESTRICT_BYTES + N_INIT + MAX_PAGE_BYTES + 384;
    pub const MAX_PC_BYTES: usize = 32 * 1_024;
    pub const NARROWING: [&str; 8] =
        ["venues", "taxed", "limits", "features", "fee", "oneclick", "home", "cosign"];

    /// A page as P and N_INIT count it: its escaped JSON string, quotes included.
    pub fn page_bytes(text: &str) -> usize {
        Value::String(text.to_string()).to_string().len()
    }

    /// The pages of a config written in the section shape (`{"venues": [...], "relayer": {"keys": [...]}, ...}`):
    /// base patches (no `idx`) on `venues`, overlay entries on `venues:{idx / 28}`, relayer additions on
    /// `relayer:{(idx - 32) / 56}` (each family page `{"gen", "entries" | "keys"}` at `gen`), every other section
    /// on its own page. Every compiled page is named; one the config doesn't hold is `null` (its compiled default).
    pub fn pages_of(sections: &Value, gen: u32) -> BTreeMap<String, Option<String>> {
        let mut out: BTreeMap<String, Option<String>> = PAGES.iter().map(|p| (p.to_string(), None)).collect();
        let mut overlay: BTreeMap<u64, Vec<Value>> = BTreeMap::new();
        let mut relayer: BTreeMap<u64, Vec<Value>> = BTreeMap::new();
        for (name, v) in sections.as_object().expect("sections are an object") {
            match name.as_str() {
                "venues" => {
                    let mut base = vec![];
                    for e in v.as_array().expect("venues is a list") {
                        match e.get("idx").and_then(|i| i.as_u64()) {
                            Some(i) => overlay.entry(i / OVERLAY_PAGE_IDX).or_default().push(e.clone()),
                            None => base.push(e.clone()),
                        }
                    }
                    if !base.is_empty() {
                        out.insert("venues".into(), Some(Value::Array(base).to_string()));
                    }
                }
                "relayer" => {
                    for k in v["keys"].as_array().expect("relayer.keys is a list") {
                        let i = k["idx"].as_u64().expect("a relayer addition has an idx");
                        relayer
                            .entry(i.saturating_sub(COMPILED_KEY_SLOTS) / RELAYER_PAGE_SLOTS)
                            .or_default()
                            .push(k.clone());
                    }
                }
                _ => {
                    out.insert(name.clone(), Some(v.to_string()));
                }
            }
        }
        for (k, es) in overlay {
            out.insert(format!("venues:{k}"), Some(json!({"gen": gen, "entries": es}).to_string()));
        }
        for (k, ks) in relayer {
            out.insert(format!("relayer:{k}"), Some(json!({"gen": gen, "keys": ks}).to_string()));
        }
        out
    }

    /// The arguments trading-account sends for an ask (`start_sync`: `{"pages": [...]}`, compiled order).
    pub fn ask(names: &[&str]) -> Vec<u8> {
        let mut v: Vec<&str> = names.to_vec();
        v.sort_by_key(|n| PAGES.iter().position(|p| p == n).expect("a compiled page"));
        json!({ "pages": v }).to_string().into_bytes()
    }

    /// The arguments a 1.7.0 sync sends `get_platform_pages_gen` for an ask with no venue generation transition in
    /// flight (W2c, trading-account `start_sync`: `{"pages": [...], "venue_gen": null}`).
    pub fn ask_gen(names: &[&str]) -> Vec<u8> {
        let mut v: Vec<&str> = names.to_vec();
        v.sort_by_key(|n| PAGES.iter().position(|p| p == n).expect("a compiled page"));
        json!({ "pages": v, "venue_gen": null }).to_string().into_bytes()
    }

    /// The text of a `get_platform_pages` value: `seq`, the restriction set and the pages asked (`null` when the
    /// map has no text for one).
    pub fn read_text(
        seq: u64,
        pages: &BTreeMap<String, Option<String>>,
        restrict: &Value,
        asked: &[&str],
    ) -> String {
        let m: serde_json::Map<String, Value> = asked
            .iter()
            .map(|n| (n.to_string(), pages.get(*n).cloned().flatten().map_or(Value::Null, Value::String)))
            .collect();
        json!({"seq": seq.to_string(), "restrict": restrict, "pages": m}).to_string()
    }

    fn leb(mut v: u32, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    fn section(id: u8, body: Vec<u8>, out: &mut Vec<u8>) {
        out.push(id);
        leb(body.len() as u32, out);
        out.extend(body);
    }

    fn name(s: &str, out: &mut Vec<u8>) {
        leb(s.len() as u32, out);
        out.extend(s.as_bytes());
    }

    /// A hand-assembled module whose one view answers from its own storage, keyed by its raw arguments:
    /// ```text
    /// (func (export "get_platform_pages") (local $n i64)
    ///   (call $input (i64.const 0)) (local.set $n (call $register_len (i64.const 0)))
    ///   (call $read_register (i64.const 0) (i64.const 0))
    ///   (drop (call $storage_read (local.get $n) (i64.const 0) (i64.const 1)))
    ///   (call $read_register (i64.const 1) (i64.const 0))
    ///   (call $value_return (call $register_len (i64.const 1)) (i64.const 0)))
    /// ```
    /// with 16 pages of memory (1 MiB), exported as `get_platform_pages` and as `get_platform_pages_gen` (W2c: what a
    /// 1.7.0 sync reads, `ask_gen`). An ask with nothing stored traps (register 1 unset): the account then logs
    /// `factory_unreadable`.
    pub fn mock_factory() -> Vec<u8> {
        let mut m = b"\0asm\x01\0\0\0".to_vec();
        // types: 0 (i64)->(), 1 (i64)->i64, 2 (i64,i64)->(), 3 (i64,i64,i64)->i64, 4 ()->()
        let t = vec![
            5, 0x60, 1, 0x7e, 0, 0x60, 1, 0x7e, 1, 0x7e, 0x60, 2, 0x7e, 0x7e, 0, 0x60, 3, 0x7e, 0x7e, 0x7e,
            1, 0x7e, 0x60, 0, 0,
        ];
        section(1, t, &mut m);
        let mut b = vec![5];
        for (f, ty) in [
            ("input", 0u8),
            ("register_len", 1),
            ("read_register", 2),
            ("storage_read", 3),
            ("value_return", 2),
        ] {
            name("env", &mut b);
            name(f, &mut b);
            b.extend([0x00, ty]);
        }
        section(2, b, &mut m);
        section(3, vec![1, 4], &mut m);
        section(5, vec![1, 0x00, 16], &mut m);
        let mut b = vec![3];
        name("memory", &mut b);
        b.extend([0x02, 0]);
        name("get_platform_pages", &mut b);
        b.extend([0x00, 5]);
        name("get_platform_pages_gen", &mut b);
        b.extend([0x00, 5]);
        section(7, b, &mut m);
        let f = vec![
            1, 1, 0x7e, // one i64 local
            0x42, 0, 0x10, 0, // input(0)
            0x42, 0, 0x10, 1, 0x21, 0, // n = register_len(0)
            0x42, 0, 0x42, 0, 0x10, 2, // read_register(0, 0)
            0x20, 0, 0x42, 0, 0x42, 1, 0x10, 3, 0x1a, // storage_read(n, 0, 1)
            0x42, 1, 0x42, 0, 0x10, 2, // read_register(1, 0)
            0x42, 1, 0x10, 1, 0x42, 0, 0x10, 4, // value_return(register_len(1), 0)
            0x0b,
        ];
        let mut b = vec![1];
        leb(f.len() as u32, &mut b);
        b.extend(f);
        section(10, b, &mut m);
        m
    }

    /// The factory publishes `pages` and `restrict` at `seq` from now on: the mock replaces its code (its other
    /// methods are gone: create accounts first) and stores the answer to every ask a test sends: every page (a
    /// sync with no arguments), none (`pages: []`), each page alone (an owner accept's sync), and each of `extra`.
    pub async fn publish(
        worker: &Worker<Sandbox>,
        factory: &Account,
        seq: u64,
        pages: &BTreeMap<String, Option<String>>,
        restrict: &Value,
        extra: &[Vec<&str>],
    ) -> Result<()> {
        let mock = mock_factory();
        factory.deploy(&mock).await?.into_result()?;
        let mut asks: Vec<Vec<&str>> = vec![PAGES.to_vec(), vec![]];
        asks.extend(PAGES.iter().map(|p| vec![*p]));
        asks.extend(extra.iter().cloned());
        // each ask under both views' arguments (a test's own view of the factory, and a 1.7.0 sync's read), one ask a
        // patch: every page at P under both is past the sandbox RPC's body limit in one (413 Payload Too Large)
        for a in &asks {
            let text = read_text(seq, pages, restrict, a).into_bytes();
            let (k, g) = (ask(a), ask_gen(a));
            worker
                .patch(factory.id())
                .states([(k.as_slice(), text.as_slice()), (g.as_slice(), text.as_slice())])
                .transact()
                .await?;
        }
        Ok(())
    }

    /// `publish` of a config in the section shape (`pages_of` at generation 1).
    pub async fn publish_sections(
        worker: &Worker<Sandbox>,
        factory: &Account,
        seq: u64,
        sections: &Value,
        restrict: &Value,
    ) -> Result<()> {
        publish(worker, factory, seq, &pages_of(sections, 1), restrict, &[]).await
    }

    /// Every function-call receipt of `r` as `(receiver, method, gas attached, gas burnt)` in TGas, from the
    /// node's `EXPERIMENTAL_tx_status` (a callback's budget is the gas its caller attached).
    pub async fn receipt_gas(
        env: &Env,
        r: &ExecutionFinalResult,
        sender: &AccountId,
    ) -> Result<Vec<(String, String, f64, f64)>> {
        let st = env.tx_status(&r.outcome().transaction_hash.to_string(), sender).await?;
        let t = |g: &Value| {
            g.as_u64().or_else(|| g.as_str().and_then(|s| s.parse().ok())).unwrap_or(0) as f64 / 1e12
        };
        let mut calls: BTreeMap<String, (String, String, f64)> = BTreeMap::new();
        for rc in st["receipts"].as_array().cloned().unwrap_or_default() {
            for a in rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default() {
                if let Some(f) = a.get("FunctionCall") {
                    let id = rc["receipt_id"].as_str().unwrap_or_default().to_string();
                    let to = rc["receiver_id"].as_str().unwrap_or_default().to_string();
                    calls.insert(
                        id,
                        (to, f["method_name"].as_str().unwrap_or_default().to_string(), t(&f["gas"])),
                    );
                }
            }
        }
        // the transaction's own receipt: its first outcome
        let first =
            st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str().unwrap_or_default().to_string();
        for a in st["transaction"]["actions"].as_array().cloned().unwrap_or_default() {
            if let Some(f) = a.get("FunctionCall") {
                let to = st["transaction"]["receiver_id"].as_str().unwrap_or_default().to_string();
                calls.entry(first.clone()).or_insert((
                    to,
                    f["method_name"].as_str().unwrap_or_default().to_string(),
                    t(&f["gas"]),
                ));
            }
        }
        Ok(st["receipts_outcome"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|o| {
                let (to, m, att) = calls.get(o["id"].as_str()?)?.clone();
                Some((to, m, att, t(&o["outcome"]["gas_burnt"])))
            })
            .collect())
    }

    /// C70-42 B2 round 2 (CTO 27 Nov, item 4): as `receipt_gas`, but a receipt of more than one action is named as
    /// its batch, `batch[A + B + ...]` by each action's kind (a function call by its method), never by its last call:
    /// its burn is the whole batch's. `(receiver, name, the function calls' attached gas, burnt, actions)`.
    pub async fn receipt_gas_named(
        env: &Env,
        r: &ExecutionFinalResult,
        sender: &AccountId,
    ) -> Result<Vec<(String, String, f64, f64, usize)>> {
        let st = env.tx_status(&r.outcome().transaction_hash.to_string(), sender).await?;
        let t = |g: &Value| {
            g.as_u64().or_else(|| g.as_str().and_then(|s| s.parse().ok())).unwrap_or(0) as f64 / 1e12
        };
        let name = |a: &Value| -> String {
            match a {
                Value::String(s) => s.clone(),
                Value::Object(o) => match o.get("FunctionCall") {
                    Some(f) => f["method_name"].as_str().unwrap_or_default().to_string(),
                    None => o.keys().next().cloned().unwrap_or_default(),
                },
                _ => String::new(),
            }
        };
        let of = |to: &str, acts: &[Value]| -> Option<(String, String, f64, usize)> {
            let calls: Vec<&Value> = acts.iter().filter_map(|a| a.get("FunctionCall")).collect();
            if calls.is_empty() {
                return None;
            }
            let att = calls.iter().map(|f| t(&f["gas"])).sum();
            let n = if acts.len() == 1 {
                name(&acts[0])
            } else {
                format!("batch[{}]", acts.iter().map(name).collect::<Vec<_>>().join(" + "))
            };
            Some((to.to_string(), n, att, acts.len()))
        };
        let mut rows: BTreeMap<String, (String, String, f64, usize)> = BTreeMap::new();
        for rc in st["receipts"].as_array().cloned().unwrap_or_default() {
            let acts = rc["receipt"]["Action"]["actions"].as_array().cloned().unwrap_or_default();
            if let Some(x) = of(rc["receiver_id"].as_str().unwrap_or_default(), &acts) {
                rows.insert(rc["receipt_id"].as_str().unwrap_or_default().to_string(), x);
            }
        }
        // the transaction's own receipt: its first outcome
        let first =
            st["transaction_outcome"]["outcome"]["receipt_ids"][0].as_str().unwrap_or_default().to_string();
        let acts = st["transaction"]["actions"].as_array().cloned().unwrap_or_default();
        if let Some(x) = of(st["transaction"]["receiver_id"].as_str().unwrap_or_default(), &acts) {
            rows.entry(first).or_insert(x);
        }
        Ok(st["receipts_outcome"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter_map(|o| {
                let (to, n, att, k) = rows.get(o["id"].as_str()?)?.clone();
                Some((to, n, att, t(&o["outcome"]["gas_burnt"]), k))
            })
            .collect())
    }

    /// `px` as `allocate` writes it (trading-account `Px::empty(0)`, 1,280 B; layout of 1.7.0 with C70-40's 15
    /// limits and C70-44's 255 key slots): the fixed allocation, so restrictions write in place.
    pub fn empty_px() -> Vec<u8> {
        let mut b = vec![1u8];
        b.extend([0u8; 16 + 128 + 4 + 32]); // platform_paid, venue_off, features_off, keys_refused
        b.extend([0xffu8; 15 * 16]); // limits: NO_LIMIT
        for _ in 0..16 {
            b.extend([0xff, 0xff, 0, 0, 0, 0, 0]); // patches: NO_PATCH
        }
        b.push(0);
        b.extend([0u8; 8 * 32]); // programs_off
        b.push(0);
        b.extend([0u8; 4 * 67]); // taxed
        b.push(0);
        b.extend([0u8; 4 * 32]); // fee_keys_off
        b.extend([0u8; 8 + 1]); // cosign_keys_off, cosign_k_min
        b.extend([0xffu8; 4]); // cosign_max_age: none
        b.extend([0u8; 3 * 24 + 4 + 3]); // kept_at, restricted_max_at, kept_unread_at, sync_paid_bytes, reserved
        assert_eq!(b.len(), 1_280);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cargo runs this binary in contracts/tests: this tree's build passes, another tree's panics.
    #[test]
    fn same_tree_refuses_another_trees_build() {
        same_tree(env!("CARGO_MANIFEST_DIR"));
        let other = std::env::temp_dir().join("nt-other-tree").join("tests");
        std::fs::create_dir_all(&other).unwrap();
        let r = std::panic::catch_unwind(|| same_tree(other.to_str().unwrap()));
        assert!(r.is_err(), "a build from another tree's contracts/ must be refused");
    }

    #[test]
    fn padded_is_exactly_the_size_with_one_custom_section() {
        for (len, to) in
            [(1_740_000usize, 2_000_000usize), (100, 117), (100, 100 + 1 + 2 + 128), (100, 20_000)]
        {
            let w = padded(vec![7u8; len], to);
            assert_eq!(w.len(), to);
            // custom section id 0, then its LEB128 size, which covers the rest of the file
            let (mut size, mut shift, mut i) = (0usize, 0, len + 1);
            loop {
                size |= ((w[i] & 0x7f) as usize) << shift;
                shift += 7;
                i += 1;
                if w[i - 1] & 0x80 == 0 {
                    break;
                }
            }
            assert_eq!((w[len], i + size, &w[i..i + 4]), (0, to, &[3u8, b'p', b'a', b'd'][..]));
        }
    }

    fn ids(l: &[&str]) -> Vec<AccountId> {
        l.iter().map(|s| s.parse().unwrap()).collect()
    }

    fn dcl() -> AccountId {
        "dcl.test.near".parse().unwrap()
    }

    /// m5: two failed DCL receipts are refused, on any code.
    #[test]
    fn create_two_dcl_failures_refused() {
        for legacy in [false, true] {
            let two = ids(&["dcl.test.near", "dcl.test.near"]);
            assert!(create_failures_allowed(&two, &dcl(), legacy).is_err(), "legacy {legacy}");
        }
    }

    /// m5: one failed DCL receipt is refused on 1.7.0 code (it sends nothing to the DCL).
    #[test]
    fn create_one_dcl_failure_refused_on_170() {
        assert!(create_failures_allowed(&ids(&["dcl.test.near"]), &dcl(), false).is_err());
    }

    /// m5: one failed DCL receipt is allowed on code before 1.7.0 (its old init batch); nothing failed
    /// is allowed on any code; a failure anywhere else never is.
    #[test]
    fn create_one_dcl_failure_allowed_before_170() {
        assert!(create_failures_allowed(&ids(&["dcl.test.near"]), &dcl(), true).is_ok());
        for legacy in [false, true] {
            assert!(create_failures_allowed(&[], &dcl(), legacy).is_ok(), "legacy {legacy}");
            assert!(
                create_failures_allowed(&ids(&["wrap.near"]), &dcl(), legacy).is_err(),
                "legacy {legacy}"
            );
        }
    }

    /// `Env`'s code test: 1.6.0 exports `init` and no platform reader.
    #[test]
    fn wasm_exports_reads_the_export_section() {
        let e = wasm_exports(&out("trading_account_v1_6_0"));
        assert!(e.iter().any(|n| n == "init") && e.iter().any(|n| n == "get_config"), "{e:?}");
        assert!(!e.iter().any(|n| n == "get_platform_state"));
    }
}
