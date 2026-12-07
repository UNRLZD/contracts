//! Card queue-contract, X70-11 (docs/contracts/1.7.0-inventory.md): every owner gas the clients attach, measured on the
//! TA under test (default: this build's out/, TA 1.7.0; the baseline: NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm,
//! the frozen 1.6.0, SHA256SUMS). Contract code unchanged; this file only measures.
//!
//! (1) `owner_signed` (passkey / EVM / Solana / intents owners): each op alone, and the dearest payloads, at exactly the
//!     gas the relay attaches today (services/engine/src/owner/relay-call.ts `opsGas`: max(100, 15 + need), 300 for
//!     withdraw_all / upgrade; need = packages/trade/src/owner-gas.ts, TA 1.6.0's table). Signed by a P-256 passkey
//!     (WebAuthn, the dearest verify), every standard for rotate_salt.
//! (2) the direct `owner_*` doors (NEAR-wallet owners) at the attach the terminal builds, on an account at its worst
//!     realistic state (automation key installed: on 1.7.0 a funded gas key with a retired plain key waiting; 6 tokens
//!     held for withdraw_all).
//!
//! Each row prints `OWNERGAS <version> | <row> | attach <TGas> | ok/FAILED <why> | burnt <TGas> | margin <attach -
//! burnt> | min <smallest attach, whole TGas, with every receipt ok>` (binary search; a contract refusal other than a
//! gas one is not searched). A row that only deletes part of the automation slot counts as not ok.
//!
//!   cargo test --test v170_owner_gas -- --nocapture --test-threads 4
//!   NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm cargo test --test v170_owner_gas -- --nocapture
use integration_tests::*;
use near_workspaces::operations::Function;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::{MultiPayload, Standard};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};

/// TGas each `owner_signed` op needs on TA 1.7.0, by owner-gas.ts's rule (the static gas its body attaches + 5 TGas,
/// GAS_PER_ACTION lib.rs:57, for each action it schedules; the call keeps GAS_OVERHEAD 15, policy.rs:13, on top). A
/// `:near` / `:token` suffix is the send's variant; `withdraw_all:token` is added per listed token. Cites are
/// contracts/trading-account/src at 3fcbba19b. `reclaim_dex_storage` has none: 1.7.0 refuses it at any gas (E_BAD_DEX,
/// lib.rs:2969-2971).
pub const OWNER_SIGNED_170_TGAS: &[(&str, u64)] = &[
    // lib.rs C70-52: GAS_WITHDRAW_ALL_ENTRY_BASE 70 + k * GAS_WITHDRAW_ALL_ENTRY_STEP 35
    // (phase 2 gets GAS_WITHDRAW_ALL_BASE 56 + k * GAS_WITHDRAW_ALL_PER_TOKEN 23): 70 + 6 * 35 + OVERHEAD 15 = 295 (<= 330)
    ("withdraw_all", 70),
    ("withdraw_all:token", 35),
    // owner.rs:861-897: get_approved_code_hashes GAS_FACTORY_VIEW 5 (owner.rs:26) -> on_upgrade_checked GAS_UPGRADE_CB 60
    // (owner.rs:28) + 2 x 5 = 75 by the rule; but the op refuses under MIN_APPLY_GAS 250 prepaid (owner.rs:869,
    // upgrade.rs:59; new in 1.7.0), so its need is 250 - GAS_OVERHEAD 15
    ("upgrade", 235),
    // owner.rs:1027-1030 home_gas / 1035-1102 send_home: NEAR = near_deposit GAS_NEAR_DEPOSIT 3 (lib.rs:43) +
    // ft_transfer_call GAS_INTENTS_TRANSFER 50 (lib.rs:4661) -> on_home_sent GAS_CALLBACK 22 (lib.rs:54; CTO 25 Nov
    // 13:38Z, 14 before; 10 on 1.6.0) + 3 x 5 = 90; a token: storage_deposit GAS_FT_STORAGE 8 (lib.rs:4724) -> 50 -> 22 +
    // 3 x 5 = 95 (wNEAR costed as a token)
    ("withdraw_home:near", 90),
    ("withdraw_home:token", 95),
    // lib.rs:4151-4196 send, 4751-4778 ft_to: NEAR one Transfer 5; a token storage_deposit 8 -> ft_transfer
    // GAS_FT_SEND 10 -> on_withdraw_one GAS_WITHDRAW_CB 12 (C70-42 B2's 2x rule; 10 before) + 3 x 5 = 45
    ("withdraw:near", 5),
    ("withdraw:token", 45),
    // lib.rs:4132-4146 intents_to_self: ft_withdraw 50 + 5 (wNEAR unchanged)
    ("withdraw_from_intents", 55),
    // lib.rs: C-2 non-wNEAR intents_to_self: storage_deposit GAS_FT_STORAGE 8 -> ft_withdraw 50 + 2 x 5 = 68
    ("withdraw_from_intents:token", 68),
    // lib.rs:4091-4129 send_intents: ft_transfer_call 50 -> on_intents_sent GAS_CALLBACK 22 + 2 x 5 = 82 (74 at 14; 70 on
    // 1.6.0)
    ("withdraw_via_intents", 82),
    // upgrade.rs:575-609 rescue Ft = the home send of the token (an intents-home owner): 95 (87 at 14; 83 on 1.6.0)
    ("rescue", 95),
    // C70-42 B2 (the 2x rule at 2.0 MB + 256 seen ids): owner-gas.ts's 1.7.0 prices, the relay's table. add_key: AddKey
    // -> on_key_added GAS_KEY_ADDED_CB = 2 x GAS_KEY_CB (cb_gas(BURN_KEY_CB 9 + 2) = 13.18) + 2 x 5 (its own and the
    // replace it schedules: DeleteKey + AddKey -> on_key_replaced GAS_KEY_CB) + 2 x 5 = 46.36 -> 47 (19 before)
    ("add_key", 47),
    // DeleteKey -> on_key_removed GAS_KEY_CB 13.18 + 2 x 5, or the automation key's revoke: 2 + 6 x (cb_gas(9 + 2) + 2)
    // = 93.07 -> 94 (64 / 19 before)
    ("remove_key", 94),
    // install: sweep_keys (4 x DELETE_COST 15.18) + [DeleteKey (a refill)] + AddKey -> on_automation_set cb_gas(9 + 2)
    // 13.18 + 3 x 5 = 88.89 -> 89
    ("set_automation_key", 89),
    // revoke: the slot's keys + the sweep, 6 x DELETE_COST + 2 -> 94
    ("revoke_automation", 94),
    // DeleteKey -> on_relayer_key_cleared GAS_RELAYER_DELETE_CB cb_gas(9 + 2) 13.18 + 2 x 5 -> 24
    ("clear_relayer_key", 24),
    // state only: nothing scheduled
    ("set_caps", 0),
    ("set_relayer_allowance", 0),
    ("add_withdraw_destination", 0),
    ("remove_withdraw_destination", 0),
    ("set_oneclick_config", 0),
    ("set_withdraw_cap", 0),
    ("add_auth_key", 0),
    ("remove_auth_key", 0),
    ("set_implicit_key", 0),
    ("rotate_salt", 0),
    ("set_auto_upgrade", 0),
    ("cancel_auto_upgrade", 0),
];

/// owner-gas.ts as it is today (TA 1.6.0's table; the relay sizes the attach from it).
const OWNER_SIGNED_160_TGAS: &[(&str, u64)] = &[
    ("withdraw_all", 195),
    ("withdraw_all:token", 20),
    ("upgrade", 75),
    ("withdraw_home:near", 78),
    ("withdraw_home:token", 83),
    ("withdraw:near", 5),
    ("withdraw:token", 43),
    ("withdraw_from_intents", 55),
    ("withdraw_from_intents:token", 55),
    ("withdraw_via_intents", 70),
    ("rescue", 83),
    ("reclaim_dex_storage", 25),
    ("add_key", 13),
    ("remove_key", 15),
    ("set_automation_key", 20),
    ("revoke_automation", 15),
    ("clear_relayer_key", 15),
];

/// GAS_OVERHEAD (policy.rs:13; owner-gas.ts OWNER_SIGNED_OVERHEAD_TGAS)
const OVERHEAD: u64 = 15;

/// protocol 86: the most prepaid gas one transaction carries
const TX_MAX_TGAS: u64 = 1_000;

fn need(table: &[(&str, u64)], key: &str) -> u64 {
    table.iter().find(|(k, _)| *k == key).map_or(0, |(_, v)| *v)
}

/// relay-call.ts opsGas: 15 + the 1.6.0 needs, at least 100 (300 for withdraw_all / upgrade)
fn relay_attach(keys: &[&str], solo: bool) -> u64 {
    let n = OVERHEAD + keys.iter().map(|k| need(OWNER_SIGNED_160_TGAS, k)).sum::<u64>();
    n.max(if solo { 300 } else { 100 })
}

/// 15 + the 1.7.0 needs (the TS table to come)
fn need_170(keys: &[&str]) -> u64 {
    OVERHEAD + keys.iter().map(|k| need(OWNER_SIGNED_170_TGAS, k)).sum::<u64>()
}

/// mainnet intents.near 0.4.2, the pinned fixture (ta_owner_signed.rs)
const INTENTS_HASH: &str = "HUJ89jxFhsXF17XS8L5kmxz7te8AKfdWw2xzrVYo7aoj";
const MANAGER: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
const TA_FUND: u128 = 30 * NEAR;
const N_TOKENS: usize = 6;

static RND: AtomicU64 = AtomicU64::new(1);
static SEQ: AtomicU64 = AtomicU64::new(1);

fn uniq(p: &str) -> String {
    format!("{p}{}", SEQ.fetch_add(1, Ordering::SeqCst))
}

fn wasm(var: &str, fallback: &str) -> Vec<u8> {
    std::env::var(var).ok().map(|p| std::fs::read(p).expect(var)).unwrap_or_else(|| out(fallback))
}

/// One attempt: every receipt ok (and the row's own check), its failure, the tx's total burn and its first receipt's.
#[derive(Clone, Debug, Default)]
struct Out {
    ok: bool,
    why: String,
    burnt: f64,
    /// B2 (CTO review 1): the door's own receipt (its first receipt's gas_burnt, not its callbacks)
    own: f64,
}

fn out_of(r: &ExecutionFinalResult) -> Out {
    let ok = r.is_success() && r.receipt_failures().is_empty();
    Out {
        ok,
        why: if ok { String::new() } else { reason(r) },
        burnt: r.total_gas_burnt.as_gas() as f64 / 1e12,
        own: r.receipt_outcomes().first().map_or(0.0, |o| o.gas_burnt.as_gas() as f64 / 1e12),
    }
}

/// The failure, short: the contract's code, else the runtime's error name.
fn reason(r: &ExecutionFinalResult) -> String {
    let s = format!("{:?} {:?}", r.clone().into_result().err(), r.receipt_failures());
    if let Some(i) = s.find("Smart contract panicked: ") {
        return s[i + 25..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    }
    for k in [
        "Exceeded the prepaid gas",
        "GasExceeded",
        "GasLimitExceeded",
        "NotEnoughBalance",
        "LackBalanceForState",
        "MethodNotFound",
        "MethodResolveError",
        "Deserialization",
        "Failed to deserialize",
    ] {
        if s.contains(k) {
            return k.into();
        }
    }
    s.chars().take(240).collect()
}

/// A refusal no gas changes (searching for a working attach is pointless).
fn refusal(o: &Out) -> bool {
    o.why.starts_with("E_") && o.why != "E_APPLY_GAS" && o.why != "E_GAS"
}

struct Row {
    name: String,
    attach: u64,
    at: Out,
    min: Option<u64>,
}

/// Runs `f` at today's `attach` (TGas per action, `n` actions), then searches the smallest attach that fully works
/// (`hi` per action at most). Prints and keeps the row.
async fn row<F: AsyncFn(u64) -> anyhow::Result<Out>>(
    rows: &mut Vec<Row>,
    name: &str,
    attach: u64,
    n: u64,
    f: F,
) -> anyhow::Result<Option<u64>> {
    let at = f(attach).await?;
    let hi_max = TX_MAX_TGAS / n;
    let min = if refusal(&at) {
        None
    } else {
        let (mut lo, mut hi) = (1u64, None);
        if at.ok {
            hi = Some(attach);
        } else {
            lo = attach;
            let mut g = attach + 25;
            while g <= hi_max {
                let o = f(g).await?;
                if o.ok {
                    hi = Some(g);
                    break;
                }
                if refusal(&o) {
                    break;
                }
                lo = g;
                g = if g == hi_max { hi_max + 1 } else { (g * 2).min(hi_max) };
            }
        }
        match hi {
            None => None,
            Some(mut hi) => {
                while hi - lo > 1 {
                    let mid = (lo + hi) / 2;
                    if f(mid).await?.ok {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                Some(hi)
            }
        }
    };
    print_row(&ver(), name, attach, n, &at, min);
    rows.push(Row { name: name.into(), attach, at, min });
    Ok(min)
}

fn ver() -> String {
    match std::env::var("NT_ACCOUNT_WASM") {
        Ok(p) if p.contains("1_6_0") => "1.6.0".into(),
        Ok(p) => p,
        Err(_) => "1.7.0".into(),
    }
}

fn print_row(v: &str, name: &str, attach: u64, n: u64, at: &Out, min: Option<u64>) {
    let total = attach * n;
    let state = if at.ok { "ok".to_string() } else { format!("FAILED {}", at.why) };
    let min = min.map_or("none (refused at any gas)".to_string(), |m| {
        if n > 1 {
            format!("{m} x {n}")
        } else {
            m.to_string()
        }
    });
    let att = if n > 1 { format!("{attach} x {n}") } else { attach.to_string() };
    println!(
        "OWNERGAS {v} | {name} | attach {att} | {state} | burnt {:.2} | own {:.3} | margin {:.2} | min {min}",
        at.burnt,
        at.own,
        total as f64 - at.burnt
    );
}

fn summary(rows: &[Row]) {
    let v = ver();
    println!("OWNERGAS {v} summary, {} rows:", rows.len());
    for r in rows {
        print_row(&v, &r.name, r.attach, 1, &r.at, r.min);
    }
}

struct Ctx {
    env: Env,
    intents: Contract,
    relayer: Account,
    bob: Account,
    tokens: Vec<Contract>,
    v170: bool,
}

async fn setup() -> anyhow::Result<Ctx> {
    let env = Env::new().await?;
    let code = std::fs::read(format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR")))?;
    assert_eq!(code_hash(&code), INTENTS_HASH);
    let intents = install_code(&env.worker, "intents.near", &code).await?;
    ok(intents
        .call("new")
        .args_json(
            json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()},
            "roles": {"super_admins": [env.root.id()], "admins": {}, "grantees": {}}}}),
        )
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    for a in [intents.id(), env.root.id()] {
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
        .deposit(NearToken::from_near(1_000))
        .transact()
        .await?)?;
    let relayer = sub(&env.root, "relayer", 2_000 * NEAR).await?;
    let bob = sub(&env.root, "bob", NEAR).await?;
    let mut tokens = vec![];
    for i in 0..N_TOKENS {
        let t = sub(&env.root, &format!("ft{i}"), 20 * NEAR)
            .await?
            .deploy(&out("mock_ft"))
            .await?
            .into_result()?;
        ok(t.call("new").transact().await?)?;
        tokens.push(t);
    }
    let v170 = !env.legacy_code;
    println!("OWNERGAS {} | code {} B", ver(), wasm("NT_ACCOUNT_WASM", "trading_account").len());
    Ok(Ctx { env, intents, relayer, bob, tokens, v170 })
}

impl Ctx {
    /// A signer-kind TA at `<label>.<factory>` (ta_owner_signed.rs `signer_ta_on`), funded for the sends. On code
    /// before 1.7.0 only the tx must succeed: its init batches a DCL storage_withdraw the live DCL refuses (C70-01).
    async fn signer_ta(&self, s: &Signer) -> anyhow::Result<AccountId> {
        let f = self.env.factory.id();
        ok(self.env.root.transfer_near(f, NearToken::from_yoctonear(TA_FUND + NEAR)).await?)?;
        let acc = self
            .env
            .factory
            .as_account()
            .create_subaccount(&uniq("s"))
            .initial_balance(NearToken::from_yoctonear(TA_FUND))
            .transact()
            .await?
            .into_result()?;
        let c = deploy_code(&acc, &wasm("NT_ACCOUNT_WASM", "trading_account")).await?;
        let r = c
            .call("init")
            .args_json(json!({
                "owner": s.owner_id(),
                "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": self.env.fees.id()},
                "caps": caps_json((100 * NEAR, 100 * NEAR)),
                "dex_allowlist": [
                    {"id": self.env.rhea.id(), "kind": "RheaClassic"},
                    {"id": self.env.dcl.id(), "kind": "RheaDcl"},
                    {"id": self.env.plach.id(), "kind": "Plach"},
                ],
                "wrap": self.env.wrap.id(),
                "automation": null,
                "owner_auth": {"kind": serde_json::to_value(s.kind())?, "home": "Near"},
            }))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        if self.v170 {
            ok(r)?;
        } else {
            anyhow::ensure!(r.is_success(), "init: {:?}", r.into_result().err());
        }
        let id = c.id().clone();
        self.fund(&id, 40 * NEAR).await?;
        Ok(id)
    }

    async fn fund(&self, acc: &AccountId, near: u128) -> anyhow::Result<()> {
        ok(self.env.root.transfer_near(acc, NearToken::from_yoctonear(near)).await?)?;
        Ok(())
    }

    /// queue-contract Q9 (automation-gas.md R2): a gas key's float from outside, the platform's top-up (0.5 N, what
    /// the removed `fund_automation_gas` sent here); no TA door funds a gas key.
    async fn top_up(&self, acc: &AccountId, pk: &str) -> anyhow::Result<()> {
        let hot = sub(&self.env.root, &uniq("hot"), NEAR).await?;
        integration_tests::v1::Rpc(self.env.worker.rpc_addr())
            .top_up(&hot, acc.as_str(), &pk.parse()?, NEAR / 2)
            .await
    }

    async fn salt(&self, acc: &AccountId) -> anyhow::Result<[u8; 4]> {
        let v: Value = self.env.worker.view(acc, "get_owner_auth").await?.json()?;
        let s = v["salt"].as_str().unwrap();
        Ok(std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()))
    }

    async fn sign(
        &self,
        s: &Signer,
        std: Standard,
        acc: &AccountId,
        ops: &Value,
    ) -> anyhow::Result<MultiPayload> {
        let dl = (self.env.now_ns().await? + 600_000_000_000) / 1_000_000 * 1_000_000;
        let r = RND.fetch_add(1, Ordering::SeqCst).to_le_bytes();
        let mut rnd = [0u8; 15];
        rnd[..8].copy_from_slice(&r);
        let salt = self.salt(acc).await?;
        Ok(s.sign_ops(
            std,
            &BodySpec {
                signer_id: s.owner_id(),
                verifying_contract: acc.to_string(),
                deadline_ns: dl,
                nonce: owner_auth::versioned_nonce(salt, dl, rnd),
                items_json: ops.to_string(),
            },
        ))
    }

    /// `ops` signed by `s` with `std`, relayed at `tgas`.
    async fn signed(
        &self,
        s: &Signer,
        std: Standard,
        acc: &AccountId,
        ops: Value,
        tgas: u64,
    ) -> anyhow::Result<ExecutionFinalResult> {
        let mp = self.sign(s, std, acc, &ops).await?;
        Ok(self
            .relayer
            .call(acc, "owner_signed")
            .args_json(json!({"signed": mp}))
            .gas(Gas::from_tgas(tgas))
            .transact()
            .await?)
    }

    /// The passkey owner's payload (the dearest verify) at `tgas`.
    async fn pk(&self, acc: &AccountId, ops: Value, tgas: u64) -> anyhow::Result<ExecutionFinalResult> {
        self.signed(&passkey(), Standard::WebAuthn, acc, ops, tgas).await
    }

    /// Setup steps at a generous 300 TGas: every receipt must succeed.
    async fn pk_ok(&self, acc: &AccountId, ops: Value) -> anyhow::Result<()> {
        ok(self.pk(acc, ops, 300).await?)
    }

    async fn mint(&self, t: &Contract, to: &AccountId, amount: u128) -> anyhow::Result<()> {
        ok(t.call("mint")
            .args_json(json!({"account_id": to, "amount": amount.to_string()}))
            .transact()
            .await?)
    }

    async fn give_wnear(&self, to: &AccountId, amount: u128) -> anyhow::Result<()> {
        ok(self
            .env
            .root
            .call(self.env.wrap.id(), "ft_transfer")
            .args_json(json!({"receiver_id": to, "amount": amount.to_string()}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
            .await?)
    }

    /// `amount` of `token` credited to `id` inside intents.near (plain deposit, msg = id).
    async fn fund_intents(&self, token: &AccountId, id: &str, amount: u128) -> anyhow::Result<()> {
        let from = &self.env.root;
        if token != self.env.wrap.id() {
            let t = self.tokens.iter().find(|t| t.id() == token).expect("a test token");
            self.mint(t, from.id(), amount).await?;
            self.mint(t, self.intents.id(), 0).await?;
        }
        ok(from
            .call(token, "ft_transfer_call")
            .args_json(json!({"receiver_id": self.intents.id(), "amount": amount.to_string(), "msg": id}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)
    }

    async fn on_chain(&self, acc: &AccountId, pk: &str) -> anyhow::Result<bool> {
        Ok(self.env.access_keys(acc).await?.iter().any(|k| k["public_key"] == json!(pk)))
    }

    /// A fresh account `to` registered nowhere (the worst send: a registration on every token).
    async fn fresh_to(&self) -> anyhow::Result<Account> {
        sub(&self.env.root, &uniq("to"), NEAR).await
    }
}

fn passkey() -> Signer {
    Signer::p256("x70-11-r1")
}

fn pkv(k: &SecretKey) -> String {
    pk_str(&k.public_key())
}

// ------------------------------------------------------------------ (1) owner_signed, one op a payload

/// Every op alone through `owner_signed`, signed by a passkey, at the relay's attach today; then each 1.7.0 need of
/// OWNER_SIGNED_170_TGAS asserted at GAS_OVERHEAD + need (1.7.0 only). rotate_salt by every standard.
#[tokio::test]
async fn x70_11_signed_single_ops() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let mut rows = vec![];
    let acc = c.signer_ta(&passkey()).await?;
    c.give_wnear(&acc, 50 * NEAR).await?;
    c.mint(&env.meme, &acc, 1_000_000 * NEAR).await?;

    // rotate_salt by every standard (the verify's cost per curve)
    for (label, s, std) in [
        ("raw_ed25519", Signer::ed25519("x7011-raw"), Standard::RawEd25519),
        ("nep413", Signer::ed25519("x7011-nep"), Standard::Nep413),
        ("webauthn_ed25519", Signer::ed25519("x7011-wed"), Standard::WebAuthn),
        ("erc191", Signer::secp256k1("x7011-k1"), Standard::Erc191),
        ("webauthn_p256", passkey(), Standard::WebAuthn),
    ] {
        let a = if label == "webauthn_p256" { acc.clone() } else { c.signer_ta(&s).await? };
        let f = async |g: u64| {
            anyhow::Ok(out_of(&c.signed(&s, std, &a, json!([{"op": "rotate_salt"}]), g).await?))
        };
        let attach = relay_attach(&["rotate_salt"], false);
        row(&mut rows, &format!("signed rotate_salt ({label})"), attach, 1, &f).await?;
        if c.v170 {
            let o = f(need_170(&["rotate_salt"])).await?;
            assert!(o.ok, "rotate_salt ({label}) at {}: {o:?}", need_170(&["rotate_salt"]));
        }
    }

    // each op: (row name, op key in the need tables, how one attempt runs at g TGas)
    let caps = caps_json((90 * NEAR, 90 * NEAR));
    let dest = json!({"op": "add_withdraw_destination", "label": "sol", "asset": "nep141:sol.omft.near",
        "recipient": "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM", "recipient_type": "DESTINATION_CHAIN"});
    let dests = async || -> anyhow::Result<Vec<Value>> {
        Ok(env.worker.view(&acc, "get_withdraw_destinations").await?.json()?)
    };

    macro_rules! measure {
        ($name:expr, $key:expr, $f:expr) => {{
            let f = $f;
            let attach = relay_attach(&[$key], false);
            row(&mut rows, $name, attach, 1, &f).await?;
            if c.v170 && OWNER_SIGNED_170_TGAS.iter().any(|(k, _)| *k == $key) {
                let g = need_170(&[$key]);
                let o = f(g).await?;
                assert!(o.ok, "{} at GAS_OVERHEAD + need = {g}: {o:?}", $name);
            }
        }};
    }

    measure!("signed set_caps", "set_caps", async |g: u64| {
        anyhow::Ok(out_of(&c.pk(&acc, json!([{"op": "set_caps", "caps": caps}]), g).await?))
    });
    measure!("signed set_relayer_allowance", "set_relayer_allowance", async |g: u64| {
        anyhow::Ok(out_of(
            &c.pk(&acc, json!([{"op": "set_relayer_allowance", "weekly_yocto": "5"}]), g).await?,
        ))
    });
    measure!("signed add_withdraw_destination", "add_withdraw_destination", async |g: u64| {
        let o = out_of(&c.pk(&acc, json!([dest]), g).await?);
        // keep the list as it was (the account's destination cap)
        if let Some(d) = dests().await?.last().cloned() {
            c.pk_ok(&acc, json!([{"op": "remove_withdraw_destination", "dest_id": d["dest_id"]}])).await?;
        }
        anyhow::Ok(o)
    });
    measure!("signed remove_withdraw_destination", "remove_withdraw_destination", async |g: u64| {
        c.pk_ok(&acc, json!([dest])).await?;
        let id = dests().await?.last().cloned().expect("a destination")["dest_id"].clone();
        let o = out_of(&c.pk(&acc, json!([{"op": "remove_withdraw_destination", "dest_id": id}]), g).await?);
        if !o.ok {
            c.pk_ok(&acc, json!([{"op": "remove_withdraw_destination", "dest_id": id}])).await?;
        }
        anyhow::Ok(o)
    });
    measure!("signed set_oneclick_config", "set_oneclick_config", async |g: u64| {
        let op = json!([{"op": "set_oneclick_config", "keys": [MANAGER], "max_slippage_bps": 100}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed set_withdraw_cap", "set_withdraw_cap", async |g: u64| {
        anyhow::Ok(out_of(&c.pk(&acc, json!([{"op": "set_withdraw_cap", "daily_cap_usd": "9"}]), g).await?))
    });
    measure!("signed add_auth_key", "add_auth_key", async |g: u64| {
        let bk = Signer::ed25519(&uniq("x7011-bk")).public_key().to_string();
        let o = out_of(&c.pk(&acc, json!([{"op": "add_auth_key", "public_key": bk}]), g).await?);
        if o.ok {
            c.pk_ok(&acc, json!([{"op": "remove_auth_key", "public_key": bk}])).await?;
        }
        anyhow::Ok(o)
    });
    measure!("signed remove_auth_key", "remove_auth_key", async |g: u64| {
        let bk = Signer::ed25519(&uniq("x7011-bk")).public_key().to_string();
        c.pk_ok(&acc, json!([{"op": "add_auth_key", "public_key": bk}])).await?;
        let o = out_of(&c.pk(&acc, json!([{"op": "remove_auth_key", "public_key": bk}]), g).await?);
        if !o.ok {
            c.pk_ok(&acc, json!([{"op": "remove_auth_key", "public_key": bk}])).await?;
        }
        anyhow::Ok(o)
    });
    measure!("signed set_implicit_key", "set_implicit_key", async |g: u64| {
        anyhow::Ok(out_of(&c.pk(&acc, json!([{"op": "set_implicit_key", "enabled": true}]), g).await?))
    });
    measure!("signed set_auto_upgrade", "set_auto_upgrade", async |g: u64| {
        anyhow::Ok(out_of(&c.pk(&acc, json!([{"op": "set_auto_upgrade", "enabled": true}]), g).await?))
    });
    measure!("signed cancel_auto_upgrade", "cancel_auto_upgrade", async |g: u64| {
        anyhow::Ok(out_of(&c.pk(&acc, json!([{"op": "cancel_auto_upgrade"}]), g).await?))
    });
    let milli = (NEAR / 1_000).to_string();
    measure!("signed withdraw NEAR", "withdraw:near", async |g: u64| {
        let op = json!([{"op": "withdraw", "token": null, "amount": milli, "to": c.bob.id()}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed withdraw wNEAR", "withdraw:token", async |g: u64| {
        let op = json!([{"op": "withdraw", "token": env.wrap.id(), "amount": milli, "to": c.bob.id()}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed withdraw token (to unregistered)", "withdraw:token", async |g: u64| {
        let to = c.fresh_to().await?;
        let op = json!([{"op": "withdraw", "token": env.meme.id(), "amount": milli, "to": to.id()}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed withdraw_home NEAR", "withdraw_home:near", async |g: u64| {
        let op = json!([{"op": "withdraw_home", "token": null, "amount": milli}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed withdraw_home wNEAR", "withdraw_home:token", async |g: u64| {
        let op = json!([{"op": "withdraw_home", "token": env.wrap.id(), "amount": milli}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed withdraw_home token", "withdraw_home:token", async |g: u64| {
        let op = json!([{"op": "withdraw_home", "token": env.meme.id(), "amount": milli}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed withdraw_from_intents", "withdraw_from_intents", async |g: u64| {
        c.fund_intents(env.wrap.id(), acc.as_str(), 3_000).await?;
        let op = json!([{"op": "withdraw_from_intents", "token": env.wrap.id(), "amount": "3000"}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed withdraw_from_intents token", "withdraw_from_intents:token", async |g: u64| {
        let t = c.tokens[0].id();
        c.fund_intents(t, acc.as_str(), 3_000).await?;
        let before: String = env.worker.view(t, "ft_balance_of").args_json(json!({"account_id": acc})).await?.json()?;
        let op = json!([{"op": "withdraw_from_intents", "token": t, "amount": "3000"}]);
        let mut o = out_of(&c.pk(&acc, op, g).await?);
        if o.ok && c.v170 {
            let after: String = env.worker.view(t, "ft_balance_of").args_json(json!({"account_id": acc})).await?.json()?;
            let got = after.parse::<u128>().unwrap_or(0).saturating_sub(before.parse::<u128>().unwrap_or(0));
            if got < 3_000 {
                (o.ok, o.why) = (false, format!("token pulled {got} < 3000"));
            }
        }
        anyhow::Ok(o)
    });
    if c.v170 {
        // Prove a freshly unregistered token lands at the 1.7.0 exact need (15 + 68 = 83 TGas) too.
        let t = c.tokens[1].id();
        c.fund_intents(t, acc.as_str(), 3_000).await?;
        let g = need_170(&["withdraw_from_intents:token"]);
        let op = json!([{"op": "withdraw_from_intents", "token": t, "amount": "3000"}]);
        let o = out_of(&c.pk(&acc, op, g).await?);
        assert!(o.ok, "unregistered signed withdraw_from_intents token at {g}: {o:?}");
        let got: String = env.worker.view(t, "ft_balance_of").args_json(json!({"account_id": acc})).await?.json()?;
        assert_eq!(got, "3000", "unregistered C-2 pull delivered");
    }
    measure!("signed withdraw_via_intents", "withdraw_via_intents", async |g: u64| {
        let addr = owner_auth::hex(&Sha256::digest(uniq("x7011-addr").as_bytes()));
        let op = json!([{"op": "withdraw_via_intents", "token": env.wrap.id(), "amount": "1000",
            "deposit_address": addr}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed rescue Ft", "rescue", async |g: u64| {
        let op = json!([{"op": "rescue", "asset": {"Ft": {"contract": env.meme.id(), "amount": "500"}}}]);
        anyhow::Ok(out_of(&c.pk(&acc, op, g).await?))
    });
    measure!("signed add_key", "add_key", async |g: u64| {
        let k = pkv(&SecretKey::from_random(KeyType::ED25519));
        let r = c.pk(&acc, json!([{"op": "add_key", "public_key": k}]), g).await?;
        let mut o = out_of(&r);
        if o.ok && !c.on_chain(&acc, &k).await? {
            (o.ok, o.why) = (false, "the key is not on chain".into());
        }
        anyhow::Ok(o)
    });
    measure!("signed remove_key", "remove_key", async |g: u64| {
        let k = pkv(&SecretKey::from_random(KeyType::ED25519));
        c.pk_ok(&acc, json!([{"op": "add_key", "public_key": k}])).await?;
        let mut o = out_of(&c.pk(&acc, json!([{"op": "remove_key", "public_key": k}]), g).await?);
        if o.ok && c.on_chain(&acc, &k).await? {
            (o.ok, o.why) = (false, "the key is still on chain".into());
        }
        anyhow::Ok(o)
    });
    // 1.7.0: refused at any gas (lib.rs:2969-2971); 1.6.0: storage_unregister on the live DCL 2.4.x
    let f = async |g: u64| {
        anyhow::Ok(out_of(&c.pk(&acc, json!([{"op": "reclaim_dex_storage", "dex": env.dcl.id()}]), g).await?))
    };
    row(&mut rows, "signed reclaim_dex_storage", relay_attach(&["reclaim_dex_storage"], false), 1, &f)
        .await?;
    if c.v170 {
        for g in [100, 300] {
            let o = f(g).await?;
            assert_eq!(o.why, "E_BAD_DEX", "reclaim_dex_storage at {g}: {o:?}");
        }
    }
    summary(&rows);
    Ok(())
}

// ------------------------------------------------------------------ (1) the automation slot, signed

impl Ctx {
    /// The worst realistic slot of `acc` (signed): on 1.7.0 a plain key A rotated to a funded 4-lane gas key B (A
    /// retired, waiting for a sweep); on 1.6.0 a plain key A rotated to a plain key B (A deleted in the batch).
    /// (A, B) as public keys.
    async fn signed_slot(&self, acc: &AccountId) -> anyhow::Result<(String, String)> {
        let a = pkv(&SecretKey::from_random(KeyType::ED25519));
        let b = pkv(&SecretKey::from_random(KeyType::ED25519));
        let allowance = NEAR.to_string();
        self.pk_ok(acc, json!([{"op": "set_automation_key", "public_key": a, "allowance": allowance}]))
            .await?;
        if self.v170 {
            self.pk_ok(
                acc,
                json!([{"op": "set_automation_key", "public_key": b, "allowance": "0", "gas_key": true, "lanes": 4}]),
            )
            .await?;
            self.top_up(acc, &b).await?;
        } else {
            self.pk_ok(acc, json!([{"op": "set_automation_key", "public_key": b, "allowance": allowance}]))
                .await?;
        }
        anyhow::ensure!(self.automation_current(acc).await? == json!(b), "B current");
        Ok((a, b))
    }

    async fn automation_current(&self, acc: &AccountId) -> anyhow::Result<Value> {
        Ok(self.env.worker.view(acc, "get_automation_key").await?.json()?)
    }

    /// After a revoke: the slot's key B is deleted on chain and the slot vacated. The retired A's fate in `note`.
    async fn slot_revoked(&self, acc: &AccountId, a: &str, b: &str, mut o: Out) -> anyhow::Result<Out> {
        if o.ok {
            if self.on_chain(acc, b).await? {
                (o.ok, o.why) = (false, "the slot key left on chain (retired)".into());
            } else if !self.automation_current(acc).await?.is_null() {
                (o.ok, o.why) = (false, "the slot not vacated".into());
            }
        }
        let a_left = self.on_chain(acc, a).await?;
        println!(
            "OWNERGAS {} | revoke detail | slot key B deleted {} | retired A {}",
            ver(),
            !self.on_chain(acc, b).await?,
            if a_left { "still on chain (retired, waits for a sweep)" } else { "gone" }
        );
        Ok(o)
    }
}

/// set_automation_key (a rotation from the worst slot), revoke_automation (the slot's key deleted, not left
/// retired) and clear_relayer_key (a retired key), signed, on a fresh account each attempt.
#[tokio::test]
async fn x70_11_signed_slot_ops() -> anyhow::Result<()> {
    let c = setup().await?;
    let mut rows = vec![];
    let s = passkey();
    let f = async |g: u64| {
        let acc = c.signer_ta(&s).await?;
        c.signed_slot(&acc).await?;
        let k = pkv(&SecretKey::from_random(KeyType::ED25519));
        let op = json!([{"op": "set_automation_key", "public_key": k, "allowance": NEAR.to_string()}]);
        let mut o = out_of(&c.pk(&acc, op, g).await?);
        if o.ok && c.automation_current(&acc).await? != json!(k) {
            (o.ok, o.why) = (false, "the new key is not current".into());
        }
        anyhow::Ok(o)
    };
    row(
        &mut rows,
        "signed set_automation_key (rotation)",
        relay_attach(&["set_automation_key"], false),
        1,
        &f,
    )
    .await?;
    if c.v170 {
        let g = need_170(&["set_automation_key"]);
        let o = f(g).await?;
        assert!(o.ok, "set_automation_key at {g}: {o:?}");
    }
    let f = async |g: u64| {
        let acc = c.signer_ta(&s).await?;
        let (a, b) = c.signed_slot(&acc).await?;
        let o = out_of(&c.pk(&acc, json!([{"op": "revoke_automation"}]), g).await?);
        c.slot_revoked(&acc, &a, &b, o).await
    };
    row(&mut rows, "signed revoke_automation", relay_attach(&["revoke_automation"], false), 1, &f).await?;
    if c.v170 {
        let g = need_170(&["revoke_automation"]);
        let o = f(g).await?;
        assert!(o.ok, "revoke_automation at {g}: {o:?}");
        // the retired A, cleared alone
        let f = async |g: u64| {
            let acc = c.signer_ta(&s).await?;
            let (a, _) = c.signed_slot(&acc).await?;
            let mut o = out_of(&c.pk(&acc, json!([{"op": "clear_relayer_key", "public_key": a}]), g).await?);
            if o.ok && c.on_chain(&acc, &a).await? {
                (o.ok, o.why) = (false, "the key is still on chain".into());
            }
            anyhow::Ok(o)
        };
        row(
            &mut rows,
            "signed clear_relayer_key (retired key)",
            relay_attach(&["clear_relayer_key"], false),
            1,
            &f,
        )
        .await?;
        let g = need_170(&["clear_relayer_key"]);
        let o = f(g).await?;
        assert!(o.ok, "clear_relayer_key at {g}: {o:?}");
    } else {
        // 1.6.0 deletes the old key in the rotation's own batch: no member to clear without a failed DeleteKey
        println!("OWNERGAS {} | signed clear_relayer_key | n/a: no clearable key arises on 1.6.0", ver());
    }
    summary(&rows);
    Ok(())
}

// ------------------------------------------------------------------ (1) the dearest payloads

/// 4 x withdraw_home of a token (347 today), 3 tokens + NEAR home (342), withdraw_all of 6 tokens (330) and the
/// signed upgrade to a factory-approved forward hash (300), at the relay's attach; each at 15 + its 1.7.0 need too.
#[tokio::test]
async fn x70_11_signed_dearest() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let mut rows = vec![];
    let acc = c.signer_ta(&passkey()).await?;
    for t in &c.tokens {
        c.mint(t, &acc, 1_000_000 * NEAR).await?;
    }
    let milli = (NEAR / 1_000).to_string();
    let home = |t: Option<&AccountId>| json!({"op": "withdraw_home", "token": t, "amount": milli});

    let tk = "withdraw_home:token";
    let f = async |g: u64| {
        let ops: Vec<Value> = c.tokens[..4].iter().map(|t| home(Some(t.id()))).collect();
        anyhow::Ok(out_of(&c.pk(&acc, Value::Array(ops), g).await?))
    };
    row(&mut rows, "signed 4 x withdraw_home token", relay_attach(&[tk, tk, tk, tk], false), 1, &f).await?;
    if c.v170 {
        let g = need_170(&[tk, tk, tk, tk]);
        let o = f(g).await?;
        assert!(o.ok, "4 x withdraw_home token at {g}: {o:?}");
    }
    let f = async |g: u64| {
        let mut ops: Vec<Value> = c.tokens[..3].iter().map(|t| home(Some(t.id()))).collect();
        ops.push(home(None));
        anyhow::Ok(out_of(&c.pk(&acc, Value::Array(ops), g).await?))
    };
    let keys = [tk, tk, tk, "withdraw_home:near"];
    row(&mut rows, "signed 3 tokens + NEAR home", relay_attach(&keys, false), 1, &f).await?;
    if c.v170 {
        let g = need_170(&keys);
        let o = f(g).await?;
        assert!(o.ok, "3 tokens + NEAR home at {g}: {o:?}");
    }

    // withdraw_all of 6 tokens and wNEAR, to an account registered on none (a registration each)
    let wa = async |g: u64| {
        c.fund(&acc, 10 * NEAR).await?;
        c.give_wnear(&acc, NEAR).await?;
        for t in &c.tokens {
            c.mint(t, &acc, NEAR).await?;
        }
        let to = c.fresh_to().await?;
        let tokens: Vec<&AccountId> = c.tokens.iter().map(|t| t.id()).collect();
        let r = c.pk(&acc, json!([{"op": "withdraw_all", "to": to.id(), "tokens": tokens}]), g).await?;
        let mut o = out_of(&r);
        // every listed token moved (owner_withdraw{ok: true} for each), none skipped
        let moved = r
            .logs()
            .iter()
            .filter(|l| l.contains("\"event\":\"owner_withdraw\"") && l.contains("\"ok\":true"))
            .count();
        if o.ok && (moved < N_TOKENS + 2 || r.logs().iter().any(|l| l.contains("owner_withdraw_skipped"))) {
            (o.ok, o.why) = (false, format!("{moved} of {} sends ok", N_TOKENS + 2));
        }
        anyhow::Ok(o)
    };
    let mut keys = vec!["withdraw_all"];
    keys.extend(["withdraw_all:token"; N_TOKENS]);
    row(&mut rows, "signed withdraw_all 6 tokens", relay_attach(&keys, true), 1, &wa).await?;
    if c.v170 {
        let g = need_170(&keys);
        let o = wa(g).await?;
        assert!(o.ok, "withdraw_all 6 tokens at {g}: {o:?}");
    }

    // the signed upgrade to a factory-approved forward hash (the upgrade-test build of this code), a fresh account
    // each attempt that installs
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": v2, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    let up = async |g: u64| {
        let a = c.signer_ta(&passkey()).await?;
        let r = c.pk(&a, json!([{"op": "upgrade", "code_hash": v2}]), g).await?;
        let mut o = out_of(&r);
        if o.ok && env.global_hash(&a).await?.as_deref() != Some(v2.as_str()) {
            let refused =
                r.logs().iter().find(|l| l.contains("upgrade_refused")).cloned().unwrap_or_default();
            (o.ok, o.why) = (false, format!("not installed {refused}"));
        }
        anyhow::Ok(o)
    };
    row(&mut rows, "signed upgrade", relay_attach(&["upgrade"], true), 1, &up).await?;
    if c.v170 {
        let g = need_170(&["upgrade"]);
        let o = up(g).await?;
        assert!(o.ok, "upgrade at {g}: {o:?}");
        let o = up(g - 1).await?;
        assert_eq!(o.why, "E_APPLY_GAS", "upgrade under MIN_APPLY_GAS: {o:?}");
    }
    summary(&rows);
    Ok(())
}

// ------------------------------------------------------------------ (2) the direct owner_* doors

/// The owner's wallet calls `calls` on its account in one transaction, `tgas` each, 1 yocto each.
async fn door(u: &User, calls: &[(&str, Value)], tgas: u64) -> anyhow::Result<ExecutionFinalResult> {
    let mut b = u.owner.batch(&u.account);
    for (m, a) in calls {
        b = b.call(
            Function::new(m)
                .args_json(a.clone())
                .deposit(NearToken::from_yoctonear(1))
                .gas(Gas::from_tgas(tgas)),
        );
    }
    Ok(b.transact().await?)
}

async fn door1(u: &User, m: &str, a: Value, tgas: u64) -> anyhow::Result<ExecutionFinalResult> {
    door(u, &[(m, a)], tgas).await
}

impl Ctx {
    /// A NEAR-wallet owner's account (factory) with a device key.
    async fn named(&self) -> anyhow::Result<User> {
        let u = self.env.user(&uniq("n"), 40 * NEAR, (90 * NEAR, 90 * NEAR)).await?;
        self.fund(&u.account, 20 * NEAR).await?;
        Ok(u)
    }

    /// The worst realistic slot (direct doors): as `signed_slot`. (A, B)
    async fn named_slot(&self, u: &User) -> anyhow::Result<(String, String)> {
        let a = pkv(&SecretKey::from_random(KeyType::ED25519));
        let b = pkv(&SecretKey::from_random(KeyType::ED25519));
        let set = |k: &str| json!({"public_key": k, "allowance": NEAR.to_string()});
        ok(door1(u, "owner_set_automation_key", set(&a), 300).await?)?;
        if self.v170 {
            let gk = json!({"public_key": b, "allowance": "0", "gas_key": true, "lanes": 4});
            ok(door1(u, "owner_set_automation_key", gk, 300).await?)?;
            self.top_up(&u.account, &b).await?;
        } else {
            ok(door1(u, "owner_set_automation_key", set(&b), 300).await?)?;
        }
        anyhow::ensure!(self.automation_current(&u.account).await? == json!(b), "B current");
        Ok((a, b))
    }
}

/// Every direct owner door the clients build, at the attach in the code today, on the worst realistic account.
#[tokio::test]
async fn x70_11_direct_doors() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let mut rows = vec![];
    let u = c.named().await?;
    c.named_slot(&u).await?;
    c.give_wnear(&u.account, 50 * NEAR).await?;
    c.mint(&env.meme, &u.account, 1_000_000 * NEAR).await?;
    for t in &c.tokens {
        c.mint(t, &u.account, 1_000_000 * NEAR).await?;
    }
    let ok_with = |r: &ExecutionFinalResult| out_of(r);
    let fresh = || pkv(&SecretKey::from_random(KeyType::ED25519));
    let fc = json!("FunctionCall");

    // packages/trade/src/onboarding.ts
    row(&mut rows, "owner_add_key (buildOwnerAddKeyTx)", DOOR_ADD_KEY, 1, async |g: u64| {
        let k = fresh();
        let mut o = ok_with(&door1(&u, "owner_add_key", json!({"public_key": k, "kind": fc}), g).await?);
        if o.ok && !c.on_chain(&u.account, &k).await? {
            (o.ok, o.why) = (false, "the key is not on chain".into());
        }
        anyhow::Ok(o)
    })
    .await?;
    row(&mut rows, "owner_add_key x 2 (buildOwnerAddKeysTx)", DOOR_ADD_KEY, 2, async |g: u64| {
        let (k1, k2) = (fresh(), fresh());
        let calls = [
            ("owner_add_key", json!({"public_key": k1, "kind": fc})),
            ("owner_add_key", json!({"public_key": k2, "kind": fc})),
        ];
        let mut o = ok_with(&door(&u, &calls, g).await?);
        let landed = c.on_chain(&u.account, &k1).await? && c.on_chain(&u.account, &k2).await?;
        if o.ok && !landed {
            (o.ok, o.why) = (false, "a key is not on chain".into());
        }
        anyhow::Ok(o)
    })
    .await?;
    row(
        &mut rows,
        "rekey: owner_add_key + owner_remove_key (buildRekeyTx: the add at g, the device removal at DOOR_REMOVE_DEVICE_KEY)",
        DOOR_ADD_KEY,
        1,
        async |g: u64| {
            let (new, old) = (fresh(), fresh());
            ok(door1(&u, "owner_add_key", json!({"public_key": old, "kind": fc}), 100).await?)?;
            let calls = [
                ("owner_add_key", json!({"public_key": new, "kind": fc}), g),
                ("owner_remove_key", json!({"public_key": old}), DOOR_REMOVE_DEVICE_KEY),
            ];
            let mut b = u.owner.batch(&u.account);
            for (m, a, t) in calls {
                b = b.call(
                    Function::new(m)
                        .args_json(a)
                        .deposit(NearToken::from_yoctonear(1))
                        .gas(Gas::from_tgas(t)),
                );
            }
            let mut o = ok_with(&b.transact().await?);
            let swapped = c.on_chain(&u.account, &new).await? && !c.on_chain(&u.account, &old).await?;
            if o.ok && !swapped {
                (o.ok, o.why) = (false, "the rekey did not land".into());
            }
            anyhow::Ok(o)
        },
    )
    .await?;
    row(&mut rows, "owner_remove_key (buildOwnerRemoveKeyTx)", DOOR_REMOVE_KEY, 1, async |g: u64| {
        let k = fresh();
        ok(door1(&u, "owner_add_key", json!({"public_key": k, "kind": fc}), 100).await?)?;
        let mut o = ok_with(&door1(&u, "owner_remove_key", json!({"public_key": k}), g).await?);
        if o.ok && c.on_chain(&u.account, &k).await? {
            (o.ok, o.why) = (false, "the key is still on chain".into());
        }
        anyhow::Ok(o)
    })
    .await?;
    let milli = (NEAR / 1_000).to_string();
    row(&mut rows, "owner_withdraw NEAR (:517, 50)", 50, 1, async |g: u64| {
        let a = json!({"token": null, "amount": milli, "to": u.owner.id()});
        anyhow::Ok(ok_with(&door1(&u, "owner_withdraw", a, g).await?))
    })
    .await?;
    row(
        &mut rows,
        "owner_withdraw NEAR to another account (funds/withdraw.ts:320, 30)",
        30,
        1,
        async |g: u64| {
            let a = json!({"token": null, "amount": milli, "to": c.bob.id()});
            anyhow::Ok(ok_with(&door1(&u, "owner_withdraw", a, g).await?))
        },
    )
    .await?;
    row(&mut rows, "owner_withdraw wNEAR (:517, 50)", 50, 1, async |g: u64| {
        let a = json!({"token": env.wrap.id(), "amount": milli, "to": u.owner.id()});
        anyhow::Ok(ok_with(&door1(&u, "owner_withdraw", a, g).await?))
    })
    .await?;
    row(
        &mut rows,
        "owner_withdraw token to unregistered (:517 / withdraw.ts:506, 50)",
        50,
        1,
        async |g: u64| {
            let to = c.fresh_to().await?;
            let a = json!({"token": env.meme.id(), "amount": milli, "to": to.id()});
            anyhow::Ok(ok_with(&door1(&u, "owner_withdraw", a, g).await?))
        },
    )
    .await?;
    row(&mut rows, "owner_set_caps (:536)", 30, 1, async |g: u64| {
        let a = json!({"caps": caps_json((80 * NEAR, 80 * NEAR))});
        anyhow::Ok(ok_with(&door1(&u, "owner_set_caps", a, g).await?))
    })
    .await?;
    row(&mut rows, "owner_set_relayer_allowance (:385 / :404, 10)", 10, 1, async |g: u64| {
        let a = json!({"weekly_yocto": "5"});
        anyhow::Ok(ok_with(&door1(&u, "owner_set_relayer_allowance", a, g).await?))
    })
    .await?;
    let dest = json!({"label": "sol", "asset": "nep141:sol.omft.near",
        "recipient": "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM", "recipient_type": "DESTINATION_CHAIN"});
    let last_dest = async || -> anyhow::Result<Option<Value>> {
        let d: Vec<Value> = env.worker.view(&u.account, "get_withdraw_destinations").await?.json()?;
        Ok(d.last().map(|x| x["dest_id"].clone()))
    };
    row(&mut rows, "owner_add_withdraw_destination (:739)", 30, 1, async |g: u64| {
        let o = ok_with(&door1(&u, "owner_add_withdraw_destination", dest.clone(), g).await?);
        if let Some(id) = last_dest().await? {
            ok(door1(&u, "owner_remove_withdraw_destination", json!({"dest_id": id}), 100).await?)?;
        }
        anyhow::Ok(o)
    })
    .await?;
    row(&mut rows, "owner_remove_withdraw_destination (:760)", 30, 1, async |g: u64| {
        ok(door1(&u, "owner_add_withdraw_destination", dest.clone(), 100).await?)?;
        let id = last_dest().await?.expect("a destination");
        let o = ok_with(&door1(&u, "owner_remove_withdraw_destination", json!({"dest_id": id}), g).await?);
        if !o.ok {
            ok(door1(&u, "owner_remove_withdraw_destination", json!({"dest_id": id}), 100).await?)?;
        }
        anyhow::Ok(o)
    })
    .await?;
    row(&mut rows, "owner_set_oneclick_config (:777)", 30, 1, async |g: u64| {
        let a = json!({"keys": [MANAGER], "max_slippage_bps": 100});
        anyhow::Ok(ok_with(&door1(&u, "owner_set_oneclick_config", a, g).await?))
    })
    .await?;
    row(&mut rows, "owner_withdraw_via_intents (:799, 100)", 100, 1, async |g: u64| {
        let addr = owner_auth::hex(&Sha256::digest(uniq("x7011-daddr").as_bytes()));
        let a = json!({"token": env.wrap.id(), "amount": "1000", "deposit_address": addr});
        anyhow::Ok(ok_with(&door1(&u, "owner_withdraw_via_intents", a, g).await?))
    })
    .await?;

    // apps/terminal: ownerCall's default 30 (trading/runtime/ownerCalls.ts:140)
    row(&mut rows, "owner_set_signed_enabled (Owner.tsx:308, 30)", 30, 1, async |g: u64| {
        anyhow::Ok(ok_with(&door1(&u, "owner_set_signed_enabled", json!({"enabled": true}), g).await?))
    })
    .await?;
    row(&mut rows, "owner_set_auto_upgrade (OwnerUpkeep.tsx:141, 30)", 30, 1, async |g: u64| {
        anyhow::Ok(ok_with(&door1(&u, "owner_set_auto_upgrade", json!({"enabled": true}), g).await?))
    })
    .await?;
    row(&mut rows, "owner_cancel_auto_upgrade (presaleUpgrade.ts:109, 30)", 30, 1, async |g: u64| {
        anyhow::Ok(ok_with(&door1(&u, "owner_cancel_auto_upgrade", json!({}), g).await?))
    })
    .await?;
    row(&mut rows, "owner_rescue Ft (OwnerUpkeep.tsx:120, 100)", 100, 1, async |g: u64| {
        let a = json!({"asset": {"Ft": {"contract": env.meme.id(), "amount": "500"}}});
        anyhow::Ok(ok_with(&door1(&u, "owner_rescue", a, g).await?))
    })
    .await?;

    // apps/terminal/src/trading/recover.ts: SENDS_PER_TX 4 x owner_withdraw 50 (:37, :212-214), PULLS_PER_TX 3 x
    // owner_withdraw_from_intents 80 (:34-36, :184-193)
    row(&mut rows, "recover sendTxs: 4 x owner_withdraw token (recover.ts:214)", 50, 4, async |g: u64| {
        let calls: Vec<(&str, Value)> = c.tokens[..4]
            .iter()
            .map(|t| ("owner_withdraw", json!({"token": t.id(), "amount": milli, "to": u.owner.id()})))
            .collect();
        anyhow::Ok(ok_with(&door(&u, &calls, g).await?))
    })
    .await?;
    row(
        &mut rows,
        "recover pullTxs: owner_withdraw_from_intents (recover.ts:188, 80)",
        80,
        1,
        async |g: u64| {
            c.fund_intents(env.wrap.id(), u.account.as_str(), 3_000).await?;
            let a = json!({"token": env.wrap.id(), "amount": "3000"});
            anyhow::Ok(ok_with(&door1(&u, "owner_withdraw_from_intents", a, g).await?))
        },
    )
    .await?;
    row(
        &mut rows,
        "recover pullTxs: 3 x owner_withdraw_from_intents (recover.ts:188)",
        80,
        3,
        async |g: u64| {
            let toks = [env.wrap.id(), c.tokens[0].id(), c.tokens[1].id()];
            let mut before = vec![];
            for t in toks {
                let b: String = env.worker.view(t, "ft_balance_of").args_json(json!({"account_id": &u.account})).await?.json()?;
                before.push(b.parse::<u128>().unwrap_or(0));
                c.fund_intents(t, u.account.as_str(), 3_000).await?;
            }
            let calls: Vec<(&str, Value)> = toks
                .iter()
                .map(|t| ("owner_withdraw_from_intents", json!({"token": t, "amount": "3000"})))
                .collect();
            let mut o = ok_with(&door(&u, &calls, g).await?);
            if o.ok && c.v170 {
                for (i, t) in toks.iter().enumerate() {
                    let a: String = env.worker.view(t, "ft_balance_of").args_json(json!({"account_id": &u.account})).await?.json()?;
                    let got = a.parse::<u128>().unwrap_or(0).saturating_sub(before[i]);
                    if got < 3_000 {
                        (o.ok, o.why) = (false, format!("recover {t}: pulled {got} < 3000"));
                        break;
                    }
                }
            }
            anyhow::Ok(o)
        },
    )
    .await?;

    // owner_withdraw_all 300 with 6 tokens (onboarding.ts:653), to an account registered on none
    row(&mut rows, "owner_withdraw_all 6 tokens (:653, 300)", 300, 1, async |g: u64| {
        c.fund(&u.account, 10 * NEAR).await?;
        c.give_wnear(&u.account, NEAR).await?;
        let to = c.fresh_to().await?;
        let tokens: Vec<&AccountId> = c.tokens.iter().map(|t| t.id()).collect();
        let r = door1(&u, "owner_withdraw_all", json!({"to": to.id(), "tokens": tokens}), g).await?;
        let mut o = ok_with(&r);
        let moved = r
            .logs()
            .iter()
            .filter(|l| l.contains("\"event\":\"owner_withdraw\"") && l.contains("\"ok\":true"))
            .count();
        if o.ok && (moved < N_TOKENS + 2 || r.logs().iter().any(|l| l.contains("owner_withdraw_skipped"))) {
            (o.ok, o.why) = (false, format!("{moved} of {} sends ok", N_TOKENS + 2));
        }
        for t in &c.tokens {
            c.mint(t, &u.account, NEAR).await?;
        }
        anyhow::Ok(o)
    })
    .await?;

    // owner_upgrade 300 (trading/owner/upgrade.ts:225) to the upgrade-test build, a fresh account each install
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    row(&mut rows, "owner_upgrade (owner/upgrade.ts:225, 300)", 300, 1, async |g: u64| {
        let w = c.named().await?;
        c.named_slot(&w).await?;
        let mut o = ok_with(&door1(&w, "owner_upgrade", json!({"code_hash": v2}), g).await?);
        if o.ok && env.global_hash(&w.account).await?.as_deref() != Some(v2.as_str()) {
            (o.ok, o.why) = (false, "not installed".into());
        }
        anyhow::Ok(o)
    })
    .await?;
    summary(&rows);
    Ok(())
}

/// The automation doors on the worst slot, a fresh account each attempt: owner_revoke_automation at ownerCall's 30
/// (Keys.tsx:353; the slot's key must be DELETED, not left retired), owner_set_automation_key 50 (+ the allowance 10
/// in the same tx, buildOwnerTurnOn247Tx onboarding.ts:376-391), owner_clear_relayer_key 30 (onboarding.ts:500,
/// ownerCalls.ts:108).
#[tokio::test]
async fn x70_11_direct_slot_doors() -> anyhow::Result<()> {
    let c = setup().await?;
    let mut rows = vec![];
    let revoke = async |g: u64| {
        let u = c.named().await?;
        let (a, b) = c.named_slot(&u).await?;
        let o = out_of(&door1(&u, "owner_revoke_automation", json!({}), g).await?);
        c.slot_revoked(&u.account, &a, &b, o).await
    };
    row(&mut rows, "owner_revoke_automation (ownerCall KEY_DOORS)", DOOR_REVOKE_AUTOMATION, 1, &revoke)
        .await?;
    let o = revoke(DOOR_REVOKE_AUTOMATION).await?;
    assert!(o.ok, "owner_revoke_automation at {DOOR_REVOKE_AUTOMATION} leaves the slot's key: {o:?}");

    let rotate = async |g: u64| {
        let u = c.named().await?;
        c.named_slot(&u).await?;
        let k = pkv(&SecretKey::from_random(KeyType::ED25519));
        let r =
            door1(&u, "owner_set_automation_key", json!({"public_key": k, "allowance": NEAR.to_string()}), g)
                .await?;
        let mut o = out_of(&r);
        if o.ok && c.automation_current(&u.account).await? != json!(k) {
            (o.ok, o.why) = (false, "the new key is not current".into());
        }
        anyhow::Ok(o)
    };
    row(&mut rows, "owner_set_automation_key rotation", DOOR_SET_AUTOMATION_KEY, 1, &rotate).await?;
    let turn_on = async |g: u64| {
        let u = c.named().await?;
        let k = pkv(&SecretKey::from_random(KeyType::ED25519));
        let calls = [
            ("owner_set_automation_key", json!({"public_key": k, "allowance": NEAR.to_string()})),
            ("owner_set_relayer_allowance", json!({"weekly_yocto": "5"})),
        ];
        // the tx as built: 50 then 10 (g scales the first; the second stays at its 10)
        let mut b = u.owner.batch(&u.account);
        for (i, (m, a)) in calls.iter().enumerate() {
            let t = if i == 0 { g } else { 10 };
            b = b.call(
                Function::new(m)
                    .args_json(a.clone())
                    .deposit(NearToken::from_yoctonear(1))
                    .gas(Gas::from_tgas(t)),
            );
        }
        let mut o = out_of(&b.transact().await?);
        if o.ok && c.automation_current(&u.account).await? != json!(k) {
            (o.ok, o.why) = (false, "the key is not current".into());
        }
        anyhow::Ok(o)
    };
    row(
        &mut rows,
        "buildOwnerTurnOn247Tx: set_automation_key + set_relayer_allowance 10",
        DOOR_SET_AUTOMATION_KEY,
        1,
        &turn_on,
    )
    .await?;
    if c.v170 {
        let clear = async |g: u64| {
            let u = c.named().await?;
            let (a, _) = c.named_slot(&u).await?;
            let mut o = out_of(&door1(&u, "owner_clear_relayer_key", json!({"public_key": a}), g).await?);
            if o.ok && c.on_chain(&u.account, &a).await? {
                (o.ok, o.why) = (false, "the key is still on chain".into());
            }
            anyhow::Ok(o)
        };
        row(&mut rows, "owner_clear_relayer_key retired key", DOOR_CLEAR_RELAYER_KEY, 1, &clear).await?;
    } else {
        println!("OWNERGAS {} | owner_clear_relayer_key | n/a: no clearable key arises on 1.6.0", ver());
    }
    summary(&rows);
    Ok(())
}

/// C70-42 B2 round 2 (CTO 27 Nov), item 2: TA 1.6.0's direct doors at the attaches live accounts get today
/// (build/m0-m2 packages/trade/src/onboarding.ts: add 30 single :462, 20 in buildOwnerAddKeysTx :475 and buildRekeyTx
/// :597, remove 30 single :486, 20 in buildRekeyTx :599, clear 30 :500, buildOwnerTurnOn247Tx set_automation_key 50 +
/// set_relayer_allowance 10; apps/terminal ownerCall 30 for set / revoke), each at 1.6.0's worst state the fixtures
/// build: 1,024 stored orders (ceiling::orders_full) and 256 seen ids of 64 B (ceiling::seen_full; seen_orders is
/// STATE's last field, and 1.6.0 reads STATE whole on every call). Run with
/// NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm. A `B2R2 160` row each; every one must land.
#[tokio::test]
#[ignore = "TA 1.6.0-only fixture row: run with NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm -- --ignored --nocapture"]
async fn b2r2_160_doors_at_live_attaches_at_worst_state() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    anyhow::ensure!(
        ver() == "1.6.0",
        "this row is TA 1.6.0's: NT_ACCOUNT_WASM=tests/fixtures/trading_account_v1_6_0.wasm"
    );
    let u = c.named().await?;
    c.give_wnear(&u.account, 50 * NEAR).await?;
    let acc = u.account.clone();
    // one seen id for seen_full to find STATE's last field by, and the order the ceiling copies
    ok(env.exec(&u.device, &acc, json!([{"NearDeposit": {"amount": "1000"}}]), "warm", NEAR).await?)?;
    let far = env.now_ns().await? + 30 * 3_600_000_000_000;
    let r = okr(u
        .device
        .call(&acc, "place_order")
        .args_json(
            json!({"token_in": env.wrap.id(), "token_out": env.meme.id(), "amount_in": NEAR.to_string(),
            "min_out": "1", "trigger_meta": "x".repeat(256), "expires_at_ns": far.to_string(),
            "dexes": [env.rhea.id()]}),
        )
        .gas(Gas::from_tgas(30))
        .transact()
        .await?)?;
    let tpl: u64 = r.json::<String>()?.parse()?;
    let worst = async || -> anyhow::Result<()> {
        ceiling::orders_full(&env.worker, &acc, tpl, far).await?;
        ceiling::seen_full(&env.worker, &acc).await?;
        Ok(())
    };
    let fresh = || pkv(&SecretKey::from_random(KeyType::ED25519));
    let add = |k: &str| ("owner_add_key", json!({"public_key": k, "kind": "FunctionCall"}));
    let rm = |k: &str| ("owner_remove_key", json!({"public_key": k}));
    let keys = |n: usize| (0..n).map(|_| fresh()).collect::<Vec<_>>();
    let put = async |ks: &[String]| -> anyhow::Result<()> {
        for k in ks {
            ok(door1(&u, "owner_add_key", json!({"public_key": k, "kind": "FunctionCall"}), 100).await?)?;
        }
        Ok(())
    };
    let on = async |ks: &[String]| -> anyhow::Result<Vec<bool>> {
        let mut v = vec![];
        for k in ks {
            v.push(c.on_chain(&acc, k).await?);
        }
        Ok(v)
    };
    let mut fails: Vec<String> = vec![];
    let mut report = |what: &str, attach: &str, r: &ExecutionFinalResult, landed: bool| {
        let o = out_of(r);
        let rec: Vec<String> = r
            .receipt_outcomes()
            .iter()
            .map(|x| format!("{} {:.3}", x.executor_id, x.gas_burnt.as_gas() as f64 / 1e12))
            .collect();
        let good = o.ok && landed;
        println!(
            "B2R2 160 {what} | attach {attach} | {} | own {:.3} | burnt {:.3} | receipts [{}]{}",
            if good { "ok" } else { "FAIL" },
            o.own,
            o.burnt,
            rec.join(", "),
            if good { String::new() } else { format!(" | {} landed {landed}", o.why) }
        );
        if !good {
            fails.push(what.to_string());
        }
    };

    // buildOwnerAddKeyTx: one add at 30
    worst().await?;
    let k = fresh();
    let r = door1(&u, "owner_add_key", json!({"public_key": k, "kind": "FunctionCall"}), 30).await?;
    report("owner_add_key (buildOwnerAddKeyTx)", "30", &r, c.on_chain(&acc, &k).await?);
    // buildOwnerAddKeysTx: 3 adds at 20, one tx
    worst().await?;
    let ks = keys(3);
    let r = door(&u, &ks.iter().map(|k| add(k)).collect::<Vec<_>>(), 20).await?;
    report("owner_add_key x 3 (buildOwnerAddKeysTx)", "20 x 3 = 60", &r, on(&ks).await?.iter().all(|b| *b));
    // buildRekeyTx, a device switch: 3 adds + 6 removes at 20, one tx (180)
    let old = keys(6);
    put(&old).await?;
    worst().await?;
    let new = keys(3);
    let calls: Vec<_> = new.iter().map(|k| add(k)).chain(old.iter().map(|k| rm(k))).collect();
    let r = door(&u, &calls, 20).await?;
    let landed = on(&new).await?.iter().all(|b| *b) && on(&old).await?.iter().all(|b| !*b);
    report("rekey 3 adds + 6 removes (buildRekeyTx)", "20 x 9 = 180", &r, landed);
    // the forget (removeTxs -> buildRekeyTx): 12 removes at 20, one tx (240)
    let old = keys(12);
    put(&old).await?;
    worst().await?;
    let r = door(&u, &old.iter().map(|k| rm(k)).collect::<Vec<_>>(), 20).await?;
    report("forget 12 removes (removeTxs)", "20 x 12 = 240", &r, on(&old).await?.iter().all(|b| !*b));
    // buildOwnerRemoveKeyTx: one remove at 30
    let k = fresh();
    put(std::slice::from_ref(&k)).await?;
    worst().await?;
    let r = door1(&u, "owner_remove_key", json!({"public_key": k}), 30).await?;
    report("owner_remove_key (buildOwnerRemoveKeyTx)", "30", &r, !c.on_chain(&acc, &k).await?);
    // buildOwnerTurnOn247Tx: set_automation_key 50 + set_relayer_allowance 10
    worst().await?;
    let a = fresh();
    let mut b = u.owner.batch(&acc);
    for (m, args, t) in [
        ("owner_set_automation_key", json!({"public_key": a, "allowance": NEAR.to_string()}), 50),
        ("owner_set_relayer_allowance", json!({"weekly_yocto": "5"}), 10),
    ] {
        b = b.call(
            Function::new(m).args_json(args).deposit(NearToken::from_yoctonear(1)).gas(Gas::from_tgas(t)),
        );
    }
    let r = b.transact().await?;
    let set_a = c.automation_current(&acc).await? == json!(a) && c.on_chain(&acc, &a).await?;
    report("owner_set_automation_key + allowance (buildOwnerTurnOn247Tx)", "50 + 10", &r, set_a);
    // ownerCall owner_set_automation_key (a rotation) at 30
    worst().await?;
    let b2 = fresh();
    let set = json!({"public_key": b2, "allowance": NEAR.to_string()});
    let r = door1(&u, "owner_set_automation_key", set, 30).await?;
    let set_b = c.automation_current(&acc).await? == json!(b2) && c.on_chain(&acc, &b2).await?;
    report("owner_set_automation_key rotation (ownerCall)", "30", &r, set_b);
    // ownerCall owner_revoke_automation at 30
    worst().await?;
    let r = door1(&u, "owner_revoke_automation", json!({}), 30).await?;
    report("owner_revoke_automation (ownerCall)", "30", &r, !c.on_chain(&acc, &b2).await?);
    // owner_remove_key naming the automation key (its revoke) at 30, ownerCall's attach
    let a3 = fresh();
    let set = json!({"public_key": a3, "allowance": NEAR.to_string()});
    ok(door1(&u, "owner_set_automation_key", set, 100).await?)?;
    worst().await?;
    let r = door1(&u, "owner_remove_key", json!({"public_key": a3}), 30).await?;
    report("owner_remove_key of the automation key (ownerCall)", "30", &r, !c.on_chain(&acc, &a3).await?);
    // owner_clear_relayer_key: no clearable key arises on 1.6.0 (x70_11_direct_slot_doors), so none is called
    println!("B2R2 160 owner_clear_relayer_key | attach 30 | n/a: no clearable key arises on 1.6.0");
    let oi = ceiling::raw_record(&env.worker, &acc, b"oi").await?.expect("oi");
    let n: Vec<(u64, u64)> = borsh::from_slice(&oi)?;
    println!("B2R2 160 state: {} stored orders, 256 seen ids; fails {fails:?}", n.len());
    anyhow::ensure!(fails.is_empty(), "1.6.0 doors short at the live attaches: {fails:?}");
    Ok(())
}

/// C70-52 C7: measures real per-kind burns (entry, phase 2 `on_withdraw_all_balances`, and report
/// `on_withdraw_all_report`) at 1 token and ceiling (17 tokens), plus C3 counts at 300/400/1000 TGas.
#[tokio::test]
async fn c70_52_c7_withdraw_all_per_kind_burns() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let u = c.named().await?;
    let ta = &u.account;
    let reg_to = sub(&env.root, &uniq("regto"), NEAR).await?;

    let broken =
        sub(&env.root, &uniq("brk"), 5 * NEAR).await?.deploy(&out("gas_burner")).await?.into_result()?;
    let mut extras = vec![];
    for i in 0..17 {
        let t = sub(&env.root, &uniq(&format!("c7t{i}")), 5 * NEAR)
            .await?
            .deploy(&out("mock_ft"))
            .await?
            .into_result()?;
        ok(t.call("new").transact().await?)?;
        c.mint(&t, ta, 1_000 + i as u128).await?;
        extras.push(t);
    }
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": ta}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    // Pre-register `reg_to` on `extras[0]` so we measure registered FT vs unregistered FT cleanly
    ok(env
        .root
        .call(extras[0].id(), "storage_deposit")
        .args_json(json!({"account_id": reg_to.id(), "registration_only": true}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;

    let measure = async |label: &str,
                         to: &AccountId,
                         toks: &[&AccountId],
                         k: usize,
                         tgas: u64|
           -> anyhow::Result<()> {
        c.fund(ta, 10 * NEAR).await?;
        let r = door1(&u, "owner_withdraw_all", json!({"to": to, "tokens": toks}), tgas).await?;
        assert!(r.is_success(), "{label}: {:?}", r.clone().into_result().err());
        let ta_receipts: Vec<_> = r
            .receipt_outcomes()
            .iter()
            .filter(|o| &o.executor_id == ta && o.gas_burnt.as_gas() > 500_000_000_000)
            .collect();
        let entry_burn = ta_receipts.first().map_or(0.0, |o| o.gas_burnt.as_gas() as f64 / 1e12);
        let phase2_burn = ta_receipts.get(1).map_or(0.0, |o| o.gas_burnt.as_gas() as f64 / 1e12);
        let report_burn = ta_receipts
            .iter()
            .rev()
            .find(|o| o.logs.iter().any(|l| l.contains("\"token\":\"near\"")))
            .map_or(0.0, |o| o.gas_burnt.as_gas() as f64 / 1e12);
        let phase2_own = 21.0 + 5.0 * (k as f64);
        let report_own = 25.0;
        println!(
            "C7_WALL {label} (k={k}, attach={tgas}) | entry={entry_burn:.3} | phase2={phase2_burn:.3} (half={:.3}) | report={report_burn:.3} (half={:.3})",
            phase2_own / 2.0,
            report_own / 2.0
        );
        assert!(
            phase2_burn <= phase2_own / 2.0,
            "{label}: phase2 burn {phase2_burn:.3} > half of {phase2_own:.3}"
        );
        assert!(
            report_burn <= report_own / 2.0,
            "{label}: report burn {report_burn:.3} > half of {report_own:.3}"
        );
        Ok(())
    };

    // 1) 1 registered FT + wNEAR
    c.give_wnear(ta, NEAR / 10).await?;
    measure("reg_ft+wnear", reg_to.id(), &[extras[0].id()], 1, 300).await?;

    // 2) 1 unregistered FT
    let unreg_to = sub(&env.root, &uniq("unreg"), NEAR).await?;
    measure("unreg_ft", unreg_to.id(), &[extras[1].id()], 1, 300).await?;

    // 3) broken / failing token (`gas_burner`) + missing / unreadable token
    let ghost_tok: AccountId =
        format!("missing-tok-{}.test.near", SEQ.fetch_add(1, Ordering::SeqCst)).parse()?;
    measure("failing+unreadable", unreg_to.id(), &[broken.id(), &ghost_tok], 2, 300).await?;

    // 4) C3 counts at 300 (6), 400 (9), 1000 (17)
    let mint_all = async || -> anyhow::Result<()> {
        for t in &extras {
            c.mint(t, ta, 1_000).await?;
        }
        Ok(())
    };
    let refs: Vec<&AccountId> = extras.iter().map(|t| t.id()).collect();

    mint_all().await?;
    let dest_6 = sub(&env.root, &uniq("d6"), NEAR).await?;
    measure("c3_300_tgas_6_tok", dest_6.id(), &refs[..6], 6, 300).await?;

    mint_all().await?;
    let dest_9 = sub(&env.root, &uniq("d9"), NEAR).await?;
    measure("c3_400_tgas_9_tok", dest_9.id(), &refs[..9], 9, 400).await?;

    mint_all().await?;
    c.give_wnear(ta, NEAR / 10).await?;
    let dest_17 = sub(&env.root, &uniq("d17"), NEAR).await?;
    measure("c7_ceiling_17_tok", dest_17.id(), &refs, 17, 1_000).await?;
    Ok(())
}
