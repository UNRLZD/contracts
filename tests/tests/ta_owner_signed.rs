//! TA 1.6.0 owner signatures on a real chain (docs/owner-v16-spec.md §4–§5): every owner op
//! through `owner_signed` via every standard its owner kind signs with, the negative matrix,
//! home withdraws into the REAL mainnet intents.near wasm, the factory-approved signed upgrade
//! with the old-code guard, migrate from pre-1.6 code, and gas per arm.
use integration_tests::*;
use near_workspaces::types::{Gas, KeyType, NearToken, SecretKey};
use near_workspaces::{Account, AccountId, Contract};
use owner_auth::testkit::{with_high_s, with_v27, BodySpec, Signer};
use owner_auth::{MultiPayload, Standard};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};

/// mainnet intents.near 0.4.2 (near/intents fa44ede9), the pinned fixture (factory_v13.rs).
const INTENTS_HASH: &str = "HUJ89jxFhsXF17XS8L5kmxz7te8AKfdWw2xzrVYo7aoj";
const MANAGER: &str = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
const TA_FUND: u128 = 30 * NEAR;

static RND: AtomicU64 = AtomicU64::new(1);

fn wasm(var: &str, fallback: &str) -> Vec<u8> {
    std::env::var(var).ok().map(|p| std::fs::read(p).expect(var)).unwrap_or_else(|| out(fallback))
}

struct Ctx {
    env: Env,
    intents: Contract,
    relayer: Account,
    bob: Account,
}

async fn setup() -> anyhow::Result<Ctx> {
    let env = Env::new().await?;
    let p = format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR"));
    let code = std::fs::read(&p)?;
    assert_eq!(code_hash(&code), INTENTS_HASH);
    let intents = install_code(&env.worker, "intents.near", &code).await?;
    let root = env.root.id();
    ok(intents
        .call("new")
        .args_json(
            json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()},
            "roles": {"super_admins": [root], "admins": {}, "grantees": {}}}}),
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
        .deposit(NearToken::from_near(100))
        .transact()
        .await?)?;
    let relayer = sub(&env.root, "relayer", 50 * NEAR).await?;
    let bob = sub(&env.root, "bob", NEAR).await?;
    Ok(Ctx { env, intents, relayer, bob })
}

impl Ctx {
    /// A TA for a signer-kind owner at `<label>.<factory>` (its parent is the factory, as a
    /// factory-created account's is), initialised as factory 1.3.0 would (`owner_auth`).
    async fn signer_ta(&self, label: &str, s: &Signer, home: &str) -> anyhow::Result<AccountId> {
        let (acc, init) =
            self.signer_ta_on(label, s, home, &wasm("NT_ACCOUNT_WASM", "trading_account")).await?;
        ok(init)?;
        Ok(acc)
    }

    /// `signer_ta` on the given code, with its `init` outcome.
    async fn signer_ta_on(
        &self,
        label: &str,
        s: &Signer,
        home: &str,
        code: &[u8],
    ) -> anyhow::Result<(AccountId, near_workspaces::result::ExecutionFinalResult)> {
        let f = self.env.factory.id();
        assert!(self
            .env
            .root
            .transfer_near(f, NearToken::from_yoctonear(TA_FUND + NEAR))
            .await?
            .is_success());
        let acc = self
            .env
            .factory
            .as_account()
            .create_subaccount(label)
            .initial_balance(NearToken::from_yoctonear(TA_FUND))
            .transact()
            .await?
            .into_result()?;
        let c = deploy_code(&acc, code).await?;
        let kind = serde_json::to_value(s.kind())?;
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
                "owner_auth": {"kind": kind, "home": home},
            }))
            .gas(Gas::from_tgas(300))
            .transact()
            .await?;
        Ok((c.id().clone(), r))
    }

    async fn owner_auth(&self, acc: &AccountId) -> anyhow::Result<Value> {
        Ok(self.env.worker.view(acc, "get_owner_auth").await?.json()?)
    }

    async fn salt(&self, acc: &AccountId) -> anyhow::Result<[u8; 4]> {
        let v = self.owner_auth(acc).await?;
        let s = v["salt"].as_str().unwrap();
        Ok(std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()))
    }

    /// `ops` signed by `s` with `std` for `vc` (the TA id unless a negative case), fresh nonce,
    /// deadline `now + ttl_s` (seconds, may be negative).
    #[allow(clippy::too_many_arguments)]
    async fn sign_for(
        &self,
        s: &Signer,
        std: Standard,
        acc: &AccountId,
        vc: &str,
        signer_id: &str,
        ops: &Value,
        ttl_s: i64,
    ) -> anyhow::Result<MultiPayload> {
        let now = self.env.now_ns().await? as i64;
        let dl = ((now + ttl_s * 1_000_000_000) / 1_000_000 * 1_000_000) as u64;
        let r = RND.fetch_add(1, Ordering::SeqCst).to_le_bytes();
        let mut rnd = [0u8; 15];
        rnd[..8].copy_from_slice(&r);
        let salt = self.salt(acc).await?;
        Ok(s.sign_ops(
            std,
            &BodySpec {
                signer_id: signer_id.into(),
                verifying_contract: vc.into(),
                deadline_ns: dl,
                nonce: owner_auth::versioned_nonce(salt, dl, rnd),
                items_json: ops.to_string(),
            },
        ))
    }

    async fn sign(
        &self,
        s: &Signer,
        std: Standard,
        acc: &AccountId,
        ops: Value,
    ) -> anyhow::Result<MultiPayload> {
        self.sign_for(s, std, acc, acc.as_str(), &s.owner_id(), &ops, 600).await
    }

    async fn submit_gas(
        &self,
        acc: &AccountId,
        mp: &MultiPayload,
        tgas: u64,
    ) -> anyhow::Result<near_workspaces::result::ExecutionFinalResult> {
        Ok(self
            .relayer
            .call(acc, "owner_signed")
            .args_json(json!({"signed": mp}))
            .gas(Gas::from_tgas(tgas))
            .transact()
            .await?)
    }

    async fn submit(
        &self,
        acc: &AccountId,
        mp: &MultiPayload,
    ) -> anyhow::Result<near_workspaces::result::ExecutionFinalResult> {
        self.submit_gas(acc, mp, 300).await
    }

    /// Signs and submits one op; the whole tx (every receipt) must succeed.
    async fn run(&self, s: &Signer, std: Standard, acc: &AccountId, op: Value) -> anyhow::Result<()> {
        let mp = self.sign(s, std, acc, json!([op])).await?;
        let r = self.submit(acc, &mp).await?;
        okr(r).map(|_| ()).map_err(|e| anyhow::anyhow!("{op}: {e}"))
    }

    async fn intents_balance(&self, id: &str) -> anyhow::Result<u128> {
        let v: String = self
            .env
            .worker
            .view(self.intents.id(), "mt_balance_of")
            .args_json(json!({"account_id": id, "token_id": format!("nep141:{}", self.env.wrap.id())}))
            .await?
            .json()?;
        Ok(v.parse()?)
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

    /// wNEAR credited to `id` inside intents (plain deposit, msg = id).
    async fn fund_intents(&self, id: &str, amount: u128) -> anyhow::Result<()> {
        ok(self
            .env
            .root
            .call(self.env.wrap.id(), "ft_transfer_call")
            .args_json(json!({"receiver_id": self.intents.id(), "amount": amount.to_string(), "msg": id}))
            .deposit(NearToken::from_yoctonear(1))
            .gas(Gas::from_tgas(100))
            .transact()
            .await?)
    }

    async fn has_key(&self, acc: &AccountId, pk: &str) -> anyhow::Result<bool> {
        Ok(self.env.access_keys(acc).await?.iter().any(|k| k["public_key"] == json!(pk)))
    }
}

fn logs_have(r: &near_workspaces::result::ExecutionFinalResult, needle: &str) -> bool {
    r.logs().iter().any(|l| l.contains(needle))
}

fn tgas(r: &near_workspaces::result::ExecutionFinalResult) -> (f64, f64) {
    let rs = gas_by_receipt(r);
    let first = rs.first().map_or(0.0, |x| x.1);
    (first, r.total_gas_burnt.as_gas() as f64 / 1e12)
}

/// Every owner op through `owner_signed`, signed by `s` with `std`, on a fresh signer-kind TA.
async fn every_op(label: &str, s: Signer, std: Standard, home: &str) -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let acc = c.signer_ta(label, &s, home).await?;
    let v = c.owner_auth(&acc).await?;
    assert_eq!(v["kind"], serde_json::to_value(s.kind())?);
    assert_eq!(v["signed_enabled"], json!(true));
    let tag = format!("{label}/{std:?}");

    // gas: single-op calls at the relayer's 100 TGas default
    let mp = c.sign(&s, std, &acc, json!([{"op": "rotate_salt"}])).await?;
    let salt0 = c.salt(&acc).await?;
    let r = okr(c.submit_gas(&acc, &mp, 100).await?)?;
    assert_ne!(c.salt(&acc).await?, salt0);
    let g_rot = tgas(&r);
    // printed here too, so a run that stops later (a red run on older code) still reports it (A-14's point check)
    println!("GAS {tag}: rotate_salt receipt {:.2} / total {:.2} TGas", g_rot.0, g_rot.1);
    let b0 = env.near_balance(c.bob.id()).await?;
    let mp = c
        .sign(
            &s,
            std,
            &acc,
            json!([{"op": "withdraw", "token": null, "amount": NEAR.to_string(), "to": c.bob.id()}]),
        )
        .await?;
    let r = okr(c.submit_gas(&acc, &mp, 100).await?)?;
    let g_wd = tgas(&r);
    assert_eq!(env.near_balance(c.bob.id()).await? - b0, NEAR, "{tag} native withdraw");

    // add_key / remove_key (device key)
    let dev = SecretKey::from_random(KeyType::ED25519).public_key();
    let devs = pk_str(&dev);
    let mp = c.sign(&s, std, &acc, json!([{"op": "add_key", "public_key": devs}])).await?;
    let r = okr(c.submit_gas(&acc, &mp, 100).await?)?;
    let g_add = tgas(&r);
    assert!(c.has_key(&acc, &devs).await?, "{tag} add_key");
    assert!(logs_have(&r, "add_key ed25519:") && logs_have(&r, "device\""), "{tag} summary names the key");

    // caps (a decrease applies now), relayer allowance
    c.run(&s, std, &acc, json!({"op": "set_caps", "caps": caps_json((NEAR, 2 * NEAR))})).await?;
    assert_eq!(env.config(&acc).await?["caps"], caps_json((NEAR, 2 * NEAR)));
    c.run(&s, std, &acc, json!({"op": "set_relayer_allowance", "weekly_yocto": "5"})).await?;
    let w: Value = env.worker.view(&acc, "get_relayer_week").await?.json()?;
    assert_eq!(w["allowance_yocto"], json!("5"));

    // automation: set, revoke; then clear_relayer_key of a non-member fails (and the failed
    // payload's nonce stays unused: the same payload fails the same way, not E_NONCE_USED)
    let auto = SecretKey::from_random(KeyType::ED25519).public_key();
    c.run(
        &s,
        std,
        &acc,
        json!({"op": "set_automation_key", "public_key": pk_str(&auto), "allowance": NEAR.to_string()}),
    )
    .await?;
    let k: Value = env.worker.view(&acc, "get_automation_key").await?.json()?;
    assert_eq!(k, json!(pk_str(&auto)));
    // v1.7 (C70-81, plan D10): the pause is a new op (the key kept on chain, still current), lifted by resume;
    // `revoke_automation` keeps 1.6.0's meaning: the slot vacated, the key deleted on chain, `automation_revoked{}`
    let rpc = integration_tests::v1::Rpc(env.worker.rpc_addr());
    let mp = c.sign(&s, std, &acc, json!([{"op": "pause_automation"}])).await?;
    let r = okr(c.submit_gas(&acc, &mp, 30).await?)?;
    println!("GAS {tag}: signed pause_automation {:?}", gas_by_receipt(&r));
    assert!(logs_have(&r, "\"event\":\"automation_paused\",\"data\":{\"by\":\"owner\"}"), "{tag} pause");
    let k: Value = env.worker.view(&acc, "get_automation_key").await?.json()?;
    assert_eq!(k, json!(pk_str(&auto)));
    assert!(rpc.key(acc.as_str(), &pk_str(&auto)).await?.is_ok(), "{tag} paused: the key kept");
    c.run(&s, std, &acc, json!({"op": "resume_automation"})).await?;
    // a field on this empty-struct op is refused, as 1.6.0 refuses one (owner_ta_vectors "NEG field on an
    // empty-struct op"): the unreleased 1.7 `delete` never gives the name a second meaning
    let mp = c.sign(&s, std, &acc, json!([{"op": "revoke_automation", "delete": true}])).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_PAYLOAD");
    let mp = c.sign(&s, std, &acc, json!([{"op": "revoke_automation"}])).await?;
    let r = okr(c.submit_gas(&acc, &mp, 30).await?)?;
    println!("GAS {tag}: signed revoke_automation {:?}", gas_by_receipt(&r));
    assert!(
        r.logs().contains(
            &"EVENT_JSON:{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"automation_revoked\",\"data\":{}}"
        ),
        "{tag} 1.6.0's event: {:?}",
        r.logs()
    );
    let k: Value = env.worker.view(&acc, "get_automation_key").await?.json()?;
    assert_eq!(k, Value::Null);
    assert!(rpc.key(acc.as_str(), &pk_str(&auto)).await?.is_err(), "{tag} revoked: the key deleted on chain");
    let stranger = SecretKey::from_random(KeyType::ED25519).public_key();
    let mp =
        c.sign(&s, std, &acc, json!([{"op": "clear_relayer_key", "public_key": pk_str(&stranger)}])).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_NO_KEY");
    fails_with(&c.submit(&acc, &mp).await?, "E_NO_KEY");

    // DCL storage back: gone (DCL240-2, DCL 2.4.x has no storage_unregister); the op is refused
    let mp = c.sign(&s, std, &acc, json!([{"op": "reclaim_dex_storage", "dex": env.dcl.id()}])).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_BAD_DEX");

    // withdraw destinations, 1Click config, withdraw cap
    c.run(
        &s,
        std,
        &acc,
        json!({"op": "add_withdraw_destination", "label": "sol", "asset": "nep141:sol.omft.near",
        "recipient": "9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM", "recipient_type": "DESTINATION_CHAIN"}),
    )
    .await?;
    let d: Vec<Value> = env.worker.view(&acc, "get_withdraw_destinations").await?.json()?;
    assert_eq!(d.len(), 1);
    c.run(&s, std, &acc, json!({"op": "remove_withdraw_destination", "dest_id": 0})).await?;
    let d: Vec<Value> = env.worker.view(&acc, "get_withdraw_destinations").await?.json()?;
    assert!(d.is_empty());
    c.run(&s, std, &acc, json!({"op": "set_oneclick_config", "keys": [MANAGER], "max_slippage_bps": 100}))
        .await?;
    let o: Value = env.worker.view(&acc, "get_oneclick_config").await?.json()?;
    assert_eq!(o["intents"], json!("intents.near"));
    c.run(&s, std, &acc, json!({"op": "set_withdraw_cap", "daily_cap_usd": "9"})).await?;
    let wd: Value = env.worker.view(&acc, "get_withdraw_day").await?.json()?;
    assert_eq!(wd["cap_usd"], json!("9"));

    // withdraw wNEAR (unwrapped to native) and an FT
    c.give_wnear(&acc, 2 * NEAR).await?;
    let b0 = env.near_balance(c.bob.id()).await?;
    c.run(
        &s,
        std,
        &acc,
        json!({"op": "withdraw", "token": env.wrap.id(), "amount": (NEAR / 2).to_string(), "to": c.bob.id()}),
    )
    .await?;
    assert_eq!(env.near_balance(c.bob.id()).await? - b0, NEAR / 2, "{tag} wNEAR withdraw");
    ok(env.meme.call("mint").args_json(json!({"account_id": acc, "amount": "1000"})).transact().await?)?;
    c.run(&s, std, &acc, json!({"op": "withdraw", "token": env.meme.id(), "amount": "7", "to": c.bob.id()}))
        .await?;
    assert_eq!(env.ft_balance(env.meme.id(), c.bob.id()).await?, 7);

    // v1.7 (WP4, X-05; owner-call.md row 4): the escape call, signed with this standard: a NEP-145
    // storage_deposit for bob on wNEAR, named in full in the summary
    let args = json!({"account_id": c.bob.id(), "registration_only": true}).to_string();
    let mp = c
        .sign(
            &s,
            std,
            &acc,
            json!([{"op": "call", "receiver": env.wrap.id(), "method": "storage_deposit", "args": args,
                "deposit": "1250000000000000000000", "gas": (10 * TGAS).to_string()}]),
        )
        .await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    assert!(
        logs_have(
            &r,
            &format!(
                "call {} storage_deposit deposit 1250000000000000000000 gas {}",
                env.wrap.id(),
                10 * TGAS
            )
        ),
        "{tag}: {:?}",
        r.logs()
    );
    assert!(logs_have(&r, "\"event\":\"owner_call\""), "{tag}");
    env.worker.fast_forward(3).await?;
    let reg: Value = env
        .worker
        .view(env.wrap.id(), "storage_balance_of")
        .args_json(json!({"account_id": c.bob.id()}))
        .await?
        .json()?;
    assert!(!reg.is_null(), "{tag}: bob registered by the account's call");

    // home: native and wNEAR land in the owner's intents balance (never a native 0x transfer)
    let owner = s.owner_id();
    let h0 = c.intents_balance(&owner).await?;
    c.run(&s, std, &acc, json!({"op": "withdraw_home", "token": null, "amount": NEAR.to_string()})).await?;
    assert_eq!(c.intents_balance(&owner).await? - h0, NEAR, "{tag} native home");
    c.run(
        &s,
        std,
        &acc,
        json!({"op": "withdraw_home", "token": env.wrap.id(), "amount": (NEAR / 4).to_string()}),
    )
    .await?;
    assert_eq!(c.intents_balance(&owner).await? - h0, NEAR + NEAR / 4, "{tag} wNEAR home");

    // intents: fund a deposit address; pull the account's own intents balance back
    let addr = owner_auth::hex(&Sha256::digest(label.as_bytes()));
    c.run(&s, std, &acc, json!({"op": "withdraw_via_intents", "token": env.wrap.id(), "amount": "1000", "deposit_address": addr}))
        .await?;
    assert_eq!(c.intents_balance(&addr).await?, 1000);
    c.fund_intents(acc.as_str(), 3000).await?;
    let w0 = env.ft_balance(env.wrap.id(), &acc).await?;
    c.run(&s, std, &acc, json!({"op": "withdraw_from_intents", "token": env.wrap.id(), "amount": "3000"}))
        .await?;
    assert_eq!(env.ft_balance(env.wrap.id(), &acc).await? - w0, 3000);

    // auth keys: a P-256 backup (or an ed25519 one for a P-256 owner) signs; implicit key off/on
    let backup = if matches!(s, Signer::P256(_)) {
        Signer::ed25519(&format!("{label}-bk"))
    } else {
        Signer::p256(&format!("{label}-bk"))
    };
    let bstd = if matches!(backup, Signer::P256(_)) { Standard::WebAuthn } else { Standard::RawEd25519 };
    let bk = backup.public_key().to_string();
    c.run(&s, std, &acc, json!({"op": "add_auth_key", "public_key": bk})).await?;
    assert_eq!(c.owner_auth(&acc).await?["auth_keys"], json!([bk]));
    let mp = c
        .sign_for(
            &backup,
            bstd,
            &acc,
            acc.as_str(),
            &owner,
            &json!([{"op": "set_implicit_key", "enabled": false}]),
            600,
        )
        .await?;
    ok(c.submit(&acc, &mp).await?)?;
    let mp = c.sign(&s, std, &acc, json!([{"op": "rotate_salt"}])).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_NOT_OWNER");
    let mp = c
        .sign_for(
            &backup,
            bstd,
            &acc,
            acc.as_str(),
            &owner,
            &json!([{"op": "set_implicit_key", "enabled": true}]),
            600,
        )
        .await?;
    ok(c.submit(&acc, &mp).await?)?;
    c.run(&s, std, &acc, json!({"op": "remove_auth_key", "public_key": bk})).await?;
    assert_eq!(c.owner_auth(&acc).await?["auth_keys"], json!([]));

    // remove the device key; then empty the account (alone in its payload)
    c.run(&s, std, &acc, json!({"op": "remove_key", "public_key": devs})).await?;
    assert!(!c.has_key(&acc, &devs).await?, "{tag} remove_key");
    // signed upgrade to the factory-approved code
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": v2, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    c.run(&s, std, &acc, json!({"op": "upgrade", "code_hash": v2})).await?;
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    assert_eq!(env.config(&acc).await?["version"], "upgrade-test");
    assert_eq!(c.owner_auth(&acc).await?["kind"], serde_json::to_value(s.kind())?, "ow kept by migrate");
    // empty the account last (alone in its payload). The signed-path state reserve stays, so
    // the next signed calls store their nonces with no top-up.
    let m0 = env.ft_balance(env.meme.id(), c.bob.id()).await?;
    c.run(&s, std, &acc, json!({"op": "withdraw_all", "to": c.bob.id(), "tokens": [env.meme.id()]})).await?;
    env.worker.fast_forward(3).await?;
    assert_eq!(env.ft_balance(env.meme.id(), c.bob.id()).await? - m0, 993);
    assert_eq!(env.ft_balance(env.wrap.id(), &acc).await?, 0);
    for _ in 0..2 {
        c.run(&s, std, &acc, json!({"op": "rotate_salt"})).await?;
    }

    println!(
        "GAS {tag}: rotate_salt receipt {:.2} / total {:.2} TGas; withdraw native {:.2} / {:.2}; add_key {:.2} / {:.2}",
        g_rot.0, g_rot.1, g_wd.0, g_wd.1, g_add.0, g_add.1
    );
    Ok(())
}

#[tokio::test]
async fn v160_every_op_raw_ed25519() -> anyhow::Result<()> {
    every_op("sraw", Signer::ed25519("sb-raw"), Standard::RawEd25519, "Solana").await
}

#[tokio::test]
async fn v160_every_op_nep413() -> anyhow::Result<()> {
    every_op("snep", Signer::ed25519("sb-nep"), Standard::Nep413, "Near").await
}

#[tokio::test]
async fn v160_every_op_webauthn_ed25519() -> anyhow::Result<()> {
    every_op("swed", Signer::ed25519("sb-wed"), Standard::WebAuthn, "Near").await
}

#[tokio::test]
async fn v160_every_op_erc191() -> anyhow::Result<()> {
    every_op("sk1", Signer::secp256k1("sb-k1"), Standard::Erc191, "Near").await
}

#[tokio::test]
async fn v160_every_op_webauthn_p256() -> anyhow::Result<()> {
    every_op("sr1", Signer::p256("sb-r1"), Standard::WebAuthn, "Near").await
}

/// The negative matrix on chain (spec §12.3), every refusal a clean contract panic.
#[tokio::test]
async fn v160_negative_matrix_on_chain() -> anyhow::Result<()> {
    let c = setup().await?;
    let k1 = Signer::secp256k1("nm-k1");
    let r1 = Signer::p256("nm-r1");
    let ed = Signer::ed25519("nm-ed");
    let a_k1 = c.signer_ta("nk1", &k1, "Near").await?;
    let a_r1 = c.signer_ta("nr1", &r1, "Near").await?;
    let a_ed = c.signer_ta("ned", &ed, "Near").await?;
    let rot = json!([{"op": "rotate_salt"}]);
    // replay
    let mp = c.sign(&k1, Standard::Erc191, &a_k1, rot.clone()).await?;
    ok(c.submit(&a_k1, &mp).await?)?;
    fails_with(&c.submit(&a_k1, &mp).await?, "E_NONCE_SALT"); // rotate_salt voided it first
    let mp = c
        .sign(&k1, Standard::Erc191, &a_k1, json!([{"op": "set_relayer_allowance", "weekly_yocto": "7"}]))
        .await?;
    ok(c.submit(&a_k1, &mp).await?)?;
    fails_with(&c.submit(&a_k1, &mp).await?, "E_NONCE_USED");
    // cross-TA, testnet-bound, intents-bound
    let testnet = a_ed.as_str().replace(".near", ".testnet").replace(".test.", ".x.");
    for vc in [a_k1.as_str(), testnet.as_str(), "intents.near"] {
        let mp = c.sign_for(&ed, Standard::RawEd25519, &a_ed, vc, &ed.owner_id(), &rot, 600).await?;
        fails_with(&c.submit(&a_ed, &mp).await?, "E_VERIFYING_CONTRACT");
    }
    // expired; over the 15 min cap
    for (ttl, code) in [(-5, "E_DEADLINE"), (16 * 60, "E_DEADLINE")] {
        let mp = c.sign_for(&ed, Standard::Nep413, &a_ed, a_ed.as_str(), &ed.owner_id(), &rot, ttl).await?;
        fails_with(&c.submit(&a_ed, &mp).await?, code);
    }
    // secp256k1 high-s twin and v = 27: clean E_SIG (never the host's ecrecover abort)
    let mp = c.sign(&k1, Standard::Erc191, &a_k1, rot.clone()).await?;
    fails_with(&c.submit(&a_k1, &with_high_s(&mp)).await?, "E_SIG");
    fails_with(&c.submit(&a_k1, &with_v27(&mp)).await?, "E_SIG");
    // P-256 high-s, missing UV
    let mp = c.sign(&r1, Standard::WebAuthn, &a_r1, rot.clone()).await?;
    fails_with(&c.submit(&a_r1, &with_high_s(&mp)).await?, "E_HIGH_S");
    fails_with(&c.submit(&a_r1, &r1.webauthn_with(mp.text(), 0x01, "webauthn.get")).await?, "E_WEBAUTHN");
    ok(c.submit(&a_r1, &mp).await?)?;
    // wrong owner kind: a P-256 key claiming the k1 owner (both `0x`)
    let mp = c.sign_for(&r1, Standard::WebAuthn, &a_k1, a_k1.as_str(), &k1.owner_id(), &rot, 600).await?;
    fails_with(&c.submit(&a_k1, &mp).await?, "E_OWNER_KIND");
    // another key of the right curve
    let mp = c
        .sign_for(
            &Signer::ed25519("nm-other"),
            Standard::RawEd25519,
            &a_ed,
            a_ed.as_str(),
            &ed.owner_id(),
            &rot,
            600,
        )
        .await?;
    fails_with(&c.submit(&a_ed, &mp).await?, "E_NOT_OWNER");
    // a failing op reverts the nonce mark: the same payload can be sent again once it can pass
    let dev = SecretKey::from_random(KeyType::ED25519).public_key();
    let mp = c
        .sign(&ed, Standard::RawEd25519, &a_ed, json!([{"op": "remove_key", "public_key": pk_str(&dev)}]))
        .await?;
    let r = c.submit(&a_ed, &mp).await?;
    assert!(r.is_success() && !r.receipt_failures().is_empty() || r.is_failure());
    let mp2 = c
        .sign(&ed, Standard::RawEd25519, &a_ed, json!([{"op": "remove_withdraw_destination", "dest_id": 9}]))
        .await?;
    fails_with(&c.submit(&a_ed, &mp2).await?, "E_NO_DEST");
    ok(c.submit(
        &a_ed,
        &c.sign(
            &ed,
            Standard::RawEd25519,
            &a_ed,
            json!([{"op": "add_withdraw_destination", "label": "x",
        "asset": "nep141:sol.omft.near", "recipient": "r", "recipient_type": "INTENTS"}]),
        )
        .await?,
    )
    .await?)?;
    // dest 0 exists now; dest 9 still does not: the payload is still valid and unused
    fails_with(&c.submit(&a_ed, &mp2).await?, "E_NO_DEST");
    let v: Value = c.owner_auth(&a_ed).await?;
    assert!(v["nonces_live"].as_u64().unwrap() >= 1);
    Ok(())
}

/// Signed upgrade: refused unless the factory approves the hash now; code without owner
/// signatures (pre-1.6) reverts as a whole (the old-code guard); the predecessor path of a named
/// owner is unchanged.
#[tokio::test]
async fn v160_signed_upgrade_rules() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::secp256k1("up-k1");
    let acc = c.signer_ta("up1", &s, "Near").await?;
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    let up = |h: &str| json!([{"op": "upgrade", "code_hash": h}]);
    // not flagged signed: nothing approved
    let mp = c.sign(&s, Standard::Erc191, &acc, up(&v2)).await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    assert!(logs_have(&r, "\"reason\":\"not_approved\""), "{:?}", r.logs());
    assert_eq!(env.global_hash(&acc).await?, None);
    // flagged: another hash is still refused
    let set = |h: String| {
        env.admin
            .call(env.factory.id(), "set_code_hash")
            .args_json(json!({"code_hash": h, "signed_code": true}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
    };
    ok(set(v2.clone()).await?)?;
    let mp = c.sign(&s, Standard::Erc191, &acc, up(&env.code_hash)).await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    assert!(logs_have(&r, "not_approved"));
    assert_eq!(env.global_hash(&acc).await?, None);
    // old-code guard: pre-1.6 code approved by the factory -> the upgrade batch reverts whole
    let old = env.deploy_global(out("trading_account_v1_4_4")).await?;
    ok(set(old.clone()).await?)?;
    let mp = c.sign(&s, Standard::Erc191, &acc, up(&old)).await?;
    let r = c.submit(&acc, &mp).await?;
    assert!(logs_have(&r, "upgrade_started"));
    assert!(!r.receipt_failures().is_empty(), "the guard call must fail on old code");
    assert_eq!(env.global_hash(&acc).await?, None, "code unchanged");
    assert_eq!(env.config(&acc).await?["version"], "1.7.0");
    // approved: switches
    ok(set(v2.clone()).await?)?;
    let mp = c.sign(&s, Standard::Erc191, &acc, up(&v2)).await?;
    ok(c.submit(&acc, &mp).await?)?;
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    assert_eq!(env.config(&acc).await?["version"], "upgrade-test");
    Ok(())
}

/// Pre-1.6 accounts: `migrate` writes the owner record by the id rule. A named owner stays
/// predecessor-only; a NEAR implicit owner has signatures off until it opts in with a wallet tx.
#[tokio::test]
async fn v160_migrate_from_pre_16_code() -> anyhow::Result<()> {
    let env = Env::new_with(Some(out("trading_account_v1_4_4")), None).await?;
    let v16 = env.deploy_global(wasm("NT_ACCOUNT_WASM", "trading_account")).await?;
    let relayer = sub(&env.root, "relayer", 10 * NEAR).await?;
    // named owner
    let u = env.user("named", 2 * NEAR, (NEAR, NEAR)).await?;
    ok(u.owner
        .call(&u.account, "owner_upgrade")
        .args_json(json!({"code_hash": v16}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    assert_eq!(env.config(&u.account).await?["version"], "1.7.0");
    let v: Value = env.worker.view(&u.account, "get_owner_auth").await?.json()?;
    assert_eq!((v["kind"].clone(), v["signed_enabled"].clone()), (json!("Named"), json!(false)));
    // NEAR implicit owner (64 hex): an implicit account created by a transfer
    let s = Signer::ed25519("mig-implicit");
    let seed: [u8; 32] = Sha256::digest(b"nt-owner-v16-test/mig-implicit").into();
    let pk = match s.public_key() {
        owner_auth::PublicKey::Ed25519(k) => k,
        _ => unreachable!(),
    };
    let sk: SecretKey =
        format!("ed25519:{}", bs58::encode([seed.as_slice(), &pk].concat()).into_string()).parse()?;
    let implicit: AccountId = s.owner_id().parse()?;
    assert!(env.root.transfer_near(&implicit, NearToken::from_near(10)).await?.is_success());
    let owner = Account::from_secret_key(implicit.clone(), sk, &env.worker);
    let dev = SecretKey::from_random(KeyType::ED25519);
    env.created(
        owner
            .call(env.factory.id(), "create_account")
            .args_json(json!({"device_public_key": dev.public_key(), "caps": caps_json((NEAR, NEAR))}))
            .deposit(NearToken::from_near(2))
            .gas(CREATE_GAS)
            .transact()
            .await?,
    )?;
    let acc = env.account_for(&implicit).await?;
    ok(owner
        .call(&acc, "owner_upgrade")
        .args_json(json!({"code_hash": v16}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let v: Value = env.worker.view(&acc, "get_owner_auth").await?.json()?;
    assert_eq!((v["kind"].clone(), v["signed_enabled"].clone()), (json!("Ed25519"), json!(false)));
    let salt = |v: &Value| -> [u8; 4] {
        let s = v["salt"].as_str().unwrap();
        std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    };
    let body = |salt: [u8; 4], now: u64| BodySpec {
        signer_id: s.owner_id(),
        verifying_contract: acc.to_string(),
        deadline_ns: (now + 600_000_000_000) / 1_000_000 * 1_000_000,
        nonce: owner_auth::versioned_nonce(salt, (now + 600_000_000_000) / 1_000_000 * 1_000_000, [3; 15]),
        items_json: r#"[{"op":"set_relayer_allowance","weekly_yocto":"1"}]"#.into(),
    };
    let mp = s.sign_ops(Standard::RawEd25519, &body(salt(&v), env.now_ns().await?));
    let send = |mp: MultiPayload| {
        relayer
            .call(&acc, "owner_signed")
            .args_json(json!({"signed": mp}))
            .gas(Gas::from_tgas(100))
            .transact()
    };
    fails_with(&send(mp.clone()).await?, "E_SIGNED_DISABLED");
    // opt in with a wallet tx (1 yocto), then the same key signs
    ok(owner
        .call(&acc, "owner_set_signed_enabled")
        .args_json(json!({"enabled": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    ok(send(mp).await?)?;
    let w: Value = env.worker.view(&acc, "get_relayer_week").await?.json()?;
    assert_eq!(w["allowance_yocto"], json!("1"));
    Ok(())
}

/// Gas reference: the predecessor `owner_add_key` of a named owner (compare with the signed
/// `add_key` printed by the every_op tests).
#[tokio::test]
async fn v160_gas_predecessor_add_key() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("gasadd", 2 * NEAR, (NEAR, NEAR)).await?;
    let pk = SecretKey::from_random(KeyType::ED25519).public_key();
    let r = okr(u
        .owner
        .call(&u.account, "owner_add_key")
        .args_json(json!({"public_key": pk, "kind": "FunctionCall"}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let g = tgas(&r);
    println!("GAS predecessor owner_add_key: receipt {:.2} / total {:.2} TGas", g.0, g.1);
    Ok(())
}

/// F-01 on chain, v1.7 (WP4; the owner's call of 2026-10-08: the DAO multisig is the upgrade
/// authority, nothing waits; 1.6.0 waited 72 h): opt-in (signed), a permissionless schedule (eta =
/// now), an owner veto that holds even while the hash stays approved, then a new approved hash
/// installed by a permissionless apply at once (A-12: `upgrade_applied` from the new code), A-08: a
/// pending hash the factory stopped approving is dropped and nothing installs, a replayed apply
/// installs nothing. F-19: an FT rescue lands in the signed-path owner's intents balance. RED on the
/// parent and on 1.6.0 (`E_AUTO_EARLY`).
#[tokio::test]
async fn v160_auto_upgrade_and_rescue() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("au-r1");
    let acc = c.signer_ta("au1", &s, "Near").await?;
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    let set = |h: &str| {
        env.admin
            .call(env.factory.id(), "set_code_hash")
            .args_json(json!({"code_hash": h, "signed_code": true}))
            .deposit(NearToken::from_yoctonear(1))
            .transact()
    };
    let poke =
        |m: &'static str| c.relayer.call(&acc, m).args_json(json!({})).gas(Gas::from_tgas(300)).transact();
    let view = || async { anyhow::Ok(env.worker.view(&acc, "get_auto_upgrade").await?.json::<Value>()?) };
    // off by default: permissionless calls refused
    fails_with(&poke("schedule_auto_upgrade").await?, "E_AUTO_OFF");
    c.run(&s, Standard::WebAuthn, &acc, json!({"op": "set_auto_upgrade", "enabled": true})).await?;
    assert_eq!(view().await?["state_version"], 170);
    assert_eq!(view().await?["delay_ns"], json!("0"));
    // schedule: the factory approves v2; its eta is now
    ok(set(&v2).await?)?;
    let r = okr(poke("schedule_auto_upgrade").await?)?;
    assert!(logs_have(&r, "auto_upgrade_scheduled"), "{:?}", r.logs());
    let eta: u64 = view().await?["pending"]["eta_ns"].as_str().unwrap().parse()?;
    assert!(eta <= env.now_ns().await?, "no wait");
    assert_eq!(view().await?["pending"]["code_hash"], json!(v2));
    // the owner vetoes (signed): neither a schedule nor an apply takes v2, still approved
    c.run(&s, Standard::WebAuthn, &acc, json!({"op": "cancel_auto_upgrade"})).await?;
    assert_eq!(view().await?["vetoed"], json!([v2]));
    let r = okr(poke("schedule_auto_upgrade").await?)?;
    assert!(logs_have(&r, "nothing_new"));
    let r = okr(poke("apply_auto_upgrade").await?)?;
    assert!(logs_have(&r, "\"reason\":\"nothing_new\""), "{:?}", r.logs());
    let before = env.global_hash(&acc).await?;
    // a new approved code (v3 = the build under test again), scheduled
    let v3 = env.deploy_global(wasm("NT_ACCOUNT_WASM", "trading_account")).await?;
    ok(set(&v3).await?)?;
    let r = okr(poke("schedule_auto_upgrade").await?)?;
    assert!(logs_have(&r, "auto_upgrade_scheduled"), "{:?}", r.logs());
    assert_eq!(view().await?["pending"]["code_hash"], json!(v3));
    // A-08: revoked before the apply (the factory now approves v2, which is vetoed): v3's pending
    // entry is dropped and nothing installs
    ok(set(&v2).await?)?;
    let r = okr(poke("apply_auto_upgrade").await?)?;
    assert!(
        logs_have(&r, "auto_upgrade_dropped") && logs_have(&r, "\"reason\":\"not_approved\""),
        "{:?}",
        r.logs()
    );
    assert!(logs_have(&r, "\"reason\":\"nothing_new\""), "{:?}", r.logs());
    assert_eq!(view().await?["pending"], Value::Null);
    assert_eq!(env.global_hash(&acc).await?, before, "code unchanged");
    // approved again: one permissionless apply installs it at once (no schedule needed), in one
    // guarded batch; the new code confirms it
    ok(set(&v3).await?)?;
    let r = okr(poke("apply_auto_upgrade").await?)?;
    assert!(logs_have(&r, "auto_upgrade_started"), "{:?}", r.logs());
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "A-12: {:?}", r.logs());
    assert_eq!(env.global_hash(&acc).await?, Some(v3.clone()));
    let v = view().await?;
    assert_eq!((v["installed"].clone(), v["pending"].clone()), (json!(v3), Value::Null));
    // nothing new: a replayed apply and a schedule install and record nothing
    let r = okr(poke("apply_auto_upgrade").await?)?;
    assert!(logs_have(&r, "\"reason\":\"nothing_new\""), "{:?}", r.logs());
    assert!(!logs_have(&r, "auto_upgrade_started"));
    let r = okr(poke("schedule_auto_upgrade").await?)?;
    assert!(logs_have(&r, "nothing_new"), "installed code is not rescheduled");
    // F-19: an FT the flows don't use, rescued into the owner's intents balance
    ok(env.meme.call("mint").args_json(json!({"account_id": acc, "amount": "500"})).transact().await?)?;
    c.run(
        &s,
        Standard::WebAuthn,
        &acc,
        json!({"op": "rescue", "asset": {"Ft": {"contract": env.meme.id(), "amount": "500"}}}),
    )
    .await?;
    let b: String = env
        .worker
        .view(c.intents.id(), "mt_balance_of")
        .args_json(json!({"account_id": s.owner_id(), "token_id": format!("nep141:{}", env.meme.id())}))
        .await?
        .json()?;
    assert_eq!(b, "500");
    Ok(())
}

/// R2-02 on chain: a NEP-245 token (a second instance of the real intents.near code, so its
/// `mt_transfer_call` is the real NEP-245 one) held by a signed-path TA is rescued into the
/// owner's intents.near balance with the single-token `mt_transfer_call` args.
#[tokio::test]
async fn v160_rescue_nep245_into_intents() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("mt-r1");
    let acc = c.signer_ta("mt1", &s, "Near").await?;
    // mt.test.near: another intents deployment, holding wNEAR for the TA
    let code = std::fs::read(format!("{}/fixtures/intents/intents.near.wasm", env!("CARGO_MANIFEST_DIR")))?;
    let mt = install_code(&env.worker, &format!("mt.{}", env.root.id()), &code).await?;
    ok(mt
        .call("new")
        .args_json(
            json!({"config": {"wnear_id": env.wrap.id(), "fees": {"fee": 0, "fee_collector": env.fees.id()},
            "roles": {"super_admins": [env.root.id()], "admins": {}, "grantees": {}}}}),
        )
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "storage_deposit")
        .args_json(json!({"account_id": mt.id()}))
        .deposit(NearToken::from_millinear(125))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer_call")
        .args_json(json!({"receiver_id": mt.id(), "amount": "700", "msg": acc}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let tid = format!("nep141:{}", env.wrap.id());
    c.run(
        &s,
        Standard::WebAuthn,
        &acc,
        json!({"op": "rescue", "asset": {"Mt": {"contract": mt.id(), "token_id": tid, "amount": "700"}}}),
    )
    .await?;
    let left: String = env
        .worker
        .view(mt.id(), "mt_balance_of")
        .args_json(json!({"account_id": acc, "token_id": tid}))
        .await?
        .json()?;
    assert_eq!(left, "0", "moved out of the MT contract");
    let home: String = env
        .worker
        .view(c.intents.id(), "mt_balance_of")
        .args_json(json!({"account_id": s.owner_id(), "token_id": format!("nep245:{}:{tid}", mt.id())}))
        .await?
        .json()?;
    assert_eq!(home, "700", "credited to the owner's intents home");
    Ok(())
}

// ------------------------------------------------------------------ v1.7 (WP4)

async fn set_code(env: &Env, h: &str) -> anyhow::Result<()> {
    ok(env
        .admin
        .call(env.factory.id(), "set_code_hash")
        .args_json(json!({"code_hash": h, "signed_code": true}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)
}

async fn pred(
    u: &User,
    m: &str,
    args: Value,
) -> anyhow::Result<near_workspaces::result::ExecutionFinalResult> {
    Ok(u.owner
        .call(&u.account, m)
        .args_json(args)
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(50))
        .transact()
        .await?)
}

/// X-04 (Q12) on chain: a NEAR-wallet (Named) owner adds a P-256 backup key with its wallet, turns signatures
/// on, and the backup key's signature, relayed by anyone, withdraws for it (the key is then proven, A-14); a key
/// it never added is refused (`E_OWNER_KIND`: a Named owner has no implied key); the backup key can't close the
/// wallet door (`set_implicit_key` is `E_OWNER_KIND`), which keeps working. RED on the parent and on 1.6.0:
/// `owner_add_auth_key` is MethodNotFound (and 1.6.0 refuses signatures for a Named owner).
#[tokio::test]
async fn v170_named_owner_backup_key() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let u = env.user("nbk", 6 * NEAR, (NEAR, 2 * NEAR)).await?;
    let acc = u.account.clone();
    let owner = u.owner.id().to_string();
    let bk = Signer::p256("nbk-bk");
    let r = okr(pred(&u, "owner_add_auth_key", json!({"public_key": bk.public_key().to_string()})).await?)?;
    assert!(logs_have(&r, "auth_key_added"), "{:?}", r.logs());
    ok(pred(&u, "owner_set_signed_enabled", json!({"enabled": true})).await?)?;
    let b0 = env.near_balance(c.bob.id()).await?;
    let wd = json!([{"op": "withdraw", "token": null, "amount": NEAR.to_string(), "to": c.bob.id()}]);
    let mp = c.sign_for(&bk, Standard::WebAuthn, &acc, acc.as_str(), &owner, &wd, 600).await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    assert!(logs_have(&r, "auth_key_proven"), "{:?}", r.logs());
    assert_eq!(env.near_balance(c.bob.id()).await? - b0, NEAR, "the backup key moved the owner's funds");
    let v = c.owner_auth(&acc).await?;
    assert_eq!(v["proven_keys"], json!([bk.public_key().to_string()]));
    // a key the owner never added, for every standard it signs with
    let other = Signer::ed25519("nbk-other");
    for std in [Standard::Nep413, Standard::RawEd25519, Standard::WebAuthn] {
        let mp = c.sign_for(&other, std, &acc, acc.as_str(), &owner, &wd, 600).await?;
        fails_with(&c.submit(&acc, &mp).await?, "E_OWNER_KIND");
    }
    let off = json!([{"op": "set_implicit_key", "enabled": false}]);
    let mp = c.sign_for(&bk, Standard::WebAuthn, &acc, acc.as_str(), &owner, &off, 600).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_OWNER_KIND");
    // the wallet door still works, and removes the backup key (no E_LAST_KEY for a Named owner)
    ok(pred(&u, "owner_remove_auth_key", json!({"public_key": bk.public_key().to_string()})).await?)?;
    let v = c.owner_auth(&acc).await?;
    // (the view leaves `proven_keys` out while it is empty)
    assert_eq!((v["auth_keys"].clone(), v["proven_keys"].clone()), (json!([]), Value::Null));
    let mp = c.sign_for(&bk, Standard::WebAuthn, &acc, acc.as_str(), &owner, &wd, 600).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_OWNER_KIND");
    Ok(())
}

/// A-14 on chain: the proof rides the payload's receipt. An added key counts for nothing until it signs an
/// accepted payload: the implied key can't be turned off on it (`E_LAST_KEY`); a payload of it whose op fails
/// reverts its proof with it; one that lands proves it (`auth_key_proven`), and then the implied key can go.
/// RED on the parent: the implied key turns off on the unproven key.
#[tokio::test]
async fn v170_a14_proof_by_use_on_chain() -> anyhow::Result<()> {
    let c = setup().await?;
    let s = Signer::ed25519("pk-ed");
    let acc = c.signer_ta("pk1", &s, "Near").await?;
    let owner = s.owner_id();
    let bk = Signer::p256("pk-bk");
    c.run(
        &s,
        Standard::Nep413,
        &acc,
        json!({"op": "add_auth_key", "public_key": bk.public_key().to_string()}),
    )
    .await?;
    assert_eq!(c.owner_auth(&acc).await?["proven_keys"], Value::Null, "none proven (left out of the view)");
    let off = json!([{"op": "set_implicit_key", "enabled": false}]);
    let mp = c.sign(&s, Standard::Nep413, &acc, off.clone()).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_LAST_KEY");
    // the backup key's payload whose op fails: reverted, proof included
    let big =
        json!([{"op": "withdraw", "token": null, "amount": (1_000 * NEAR).to_string(), "to": c.bob.id()}]);
    let mp = c.sign_for(&bk, Standard::WebAuthn, &acc, acc.as_str(), &owner, &big, 600).await?;
    let r = c.submit(&acc, &mp).await?;
    assert!(r.is_failure(), "{:?}", r.logs());
    assert!(!logs_have(&r, "auth_key_proven"));
    assert_eq!(c.owner_auth(&acc).await?["proven_keys"], Value::Null, "no proof from a reverted payload");
    // one that lands proves it; then the implied key can be turned off
    let rot = json!([{"op": "rotate_salt"}]);
    let mp = c.sign_for(&bk, Standard::WebAuthn, &acc, acc.as_str(), &owner, &rot, 600).await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    assert!(logs_have(&r, "auth_key_proven"));
    assert_eq!(c.owner_auth(&acc).await?["proven_keys"], json!([bk.public_key().to_string()]));
    let mp = c.sign(&s, Standard::Nep413, &acc, off).await?;
    ok(c.submit(&acc, &mp).await?)?;
    assert_eq!(c.owner_auth(&acc).await?["implicit_enabled"], json!(false));
    Ok(())
}

/// A-12 (UNR-C-17) on chain: a signed `upgrade` relayed with less than 250 TGas is refused in its own receipt
/// (`E_APPLY_GAS`) and its nonce stays unused: the same payload at 300 TGas installs the approved code, and the
/// new code logs `upgrade_applied` at the end of the batch (`upgrade_started` keeps its meaning: scheduled).
/// RED on the parent: the 200 TGas relay is not refused.
#[tokio::test]
async fn v170_a12_low_gas_signed_upgrade_keeps_the_nonce() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("a12-r1");
    let acc = c.signer_ta("a12", &s, "Near").await?;
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    set_code(env, &v2).await?;
    let mp = c.sign(&s, Standard::WebAuthn, &acc, json!([{"op": "upgrade", "code_hash": v2}])).await?;
    let r = c.submit_gas(&acc, &mp, 200).await?;
    fails_with(&r, "E_APPLY_GAS");
    assert!(!logs_have(&r, "upgrade_started"));
    assert_eq!(env.global_hash(&acc).await?, None, "nothing installed");
    let r = okr(c.submit_gas(&acc, &mp, 300).await?)?;
    assert!(logs_have(&r, "\"event\":\"upgrade_started\""), "{:?}", r.logs());
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    Ok(())
}

/// C70-66 (D11: forward only) on chain: the factory approves mainnet's published 1.6.0 code again and the owner's
/// signed `upgrade` to it is refused in its own receipt (`E_EARLIER_RELEASE`): nothing scheduled, nothing installed,
/// the nonce unused; a later approved release still installs through the same door. Prints the gas of both. RED on
/// contracts/v170-final bd70765ce: the signed upgrade installs 1.6.0.
#[tokio::test]
async fn c70_66_signed_upgrade_refuses_an_earlier_release() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("c7066-r1");
    let acc = c.signer_ta("c7066", &s, "Near").await?;
    let v160 = env.deploy_global(out("trading_account_v1_6_0")).await?;
    assert_eq!(v160, "53kXHafSbLaYp8ZNbmgwDnWXrz8DtrpEvvQAHzNmY6Fu", "mainnet's published 1.6.0");
    set_code(env, &v160).await?;
    let mp = c.sign(&s, Standard::WebAuthn, &acc, json!([{"op": "upgrade", "code_hash": v160}])).await?;
    let r = c.submit(&acc, &mp).await?;
    let version = env.config(&acc).await?["version"].clone();
    println!(
        "C70-66 signed upgrade to 1.6.0: gas per receipt {:?}, (first, total) {:?} TGas; failures {:?}; logs {:?}; \
         version after {version}",
        gas_by_receipt(&r),
        tgas(&r),
        r.receipt_failures(),
        r.logs()
    );
    assert_eq!(version, "1.7.0", "C70-66: the signed upgrade installed {version} (the published 1.6.0)");
    fails_with(&r, "E_EARLIER_RELEASE");
    assert!(!logs_have(&r, "upgrade_started"));
    assert_eq!(env.global_hash(&acc).await?, None, "nothing installed");
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    set_code(env, &v2).await?;
    let mp = c.sign(&s, Standard::WebAuthn, &acc, json!([{"op": "upgrade", "code_hash": v2}])).await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    println!(
        "C70-66 signed upgrade to a later release: gas per receipt {:?}, (first, total) {:?} TGas",
        gas_by_receipt(&r),
        tgas(&r)
    );
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "{:?}", r.logs());
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    Ok(())
}

/// C70-66: `E_EARLIER_RELEASE` leaves the nonce unused, read directly: the same nonce then runs an allowed op, and a
/// third use of it is refused (`E_NONCE_USED`, so the mark is real and the first refusal didn't write it).
#[tokio::test]
async fn c70_66_refused_signed_upgrade_leaves_the_nonce_unused() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("c7066n-r1");
    let acc = c.signer_ta("c7066n", &s, "Near").await?;
    let v160 = env.deploy_global(out("trading_account_v1_6_0")).await?;
    set_code(env, &v160).await?;
    let salt = c.salt(&acc).await?;
    let deadline_ns = (env.now_ns().await? + 600_000_000_000) / 1_000_000 * 1_000_000;
    let signed = |op: Value| {
        s.sign_ops(
            Standard::WebAuthn,
            &BodySpec {
                signer_id: s.owner_id(),
                verifying_contract: acc.to_string(),
                deadline_ns,
                nonce: owner_auth::versioned_nonce(salt, deadline_ns, [7; 15]),
                items_json: json!([op]).to_string(),
            },
        )
    };
    let r = c.submit(&acc, &signed(json!({"op": "upgrade", "code_hash": v160}))).await?;
    fails_with(&r, "E_EARLIER_RELEASE");
    let allowed = signed(json!({"op": "set_auto_upgrade", "enabled": true}));
    ok(c.submit(&acc, &allowed).await?)?;
    let a: Value = env.worker.view(&acc, "get_auto_upgrade").await?.json()?;
    assert_eq!(a["enabled"], true, "the allowed op ran on the refused op's nonce");
    fails_with(&c.submit(&acc, &allowed).await?, "E_NONCE_USED");
    Ok(())
}

/// C70-66: the signed `upgrade` on an account that hopped from mainnet's 1.6.0 through 1.6.0's own signed door (its
/// guarded batch records `ch` = 1.7.0): 1.6.0 and 1.5.0 refused by name, the account stays on 1.7.0, a later release
/// installs. RED on bd70765ce (NT_ACCOUNT_WASM): the signed upgrade installs 1.6.0.
#[tokio::test]
async fn c70_66_signed_upgrade_refuses_on_a_hopped_account() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("c7066o-r1");
    // only the tx: 1.6.0's init also batches storage_withdraw on DCL, which DCL 2.4.x removed (C70-01)
    let (acc, init) = c.signer_ta_on("c7066o", &s, "Near", &out("trading_account_v1_6_0")).await?;
    assert!(init.is_success());
    assert_eq!(env.config(&acc).await?["version"], "1.6.0");
    let v170 = env.deploy_global(wasm("NT_ACCOUNT_WASM", "trading_account")).await?;
    set_code(env, &v170).await?;
    c.run(&s, Standard::WebAuthn, &acc, json!({"op": "upgrade", "code_hash": v170})).await?;
    assert_eq!(env.config(&acc).await?["version"], "1.7.0");
    assert_eq!(env.global_hash(&acc).await?.as_deref(), Some(v170.as_str()));
    let a: Value = env.worker.view(&acc, "get_auto_upgrade").await?.json()?;
    println!(
        "C70-66 hopped by the signed door: installed {} state_version {}",
        a["installed"], a["state_version"]
    );
    for name in ["trading_account_v1_6_0", "trading_account_v1_5_0"] {
        let h = env.deploy_global(out(name)).await?;
        set_code(env, &h).await?;
        let mp = c.sign(&s, Standard::WebAuthn, &acc, json!([{"op": "upgrade", "code_hash": h}])).await?;
        let r = c.submit(&acc, &mp).await?;
        let version = env.config(&acc).await?["version"].clone();
        assert_eq!(
            version, "1.7.0",
            "C70-66: the signed upgrade on a hopped account installed {version} ({name})"
        );
        fails_with(&r, "E_EARLIER_RELEASE");
        assert_eq!(env.global_hash(&acc).await?.as_deref(), Some(v170.as_str()));
    }
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    set_code(env, &v2).await?;
    c.run(&s, Standard::WebAuthn, &acc, json!({"op": "upgrade", "code_hash": v2})).await?;
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    Ok(())
}

/// C70-42 B2 (CTO review 4c): the 1.6.0 -> 1.7.0 hop through 1.6.0's own signed door at 1.6.0's worst STATE (256
/// seen ids of 64 B, `seen_orders`, read and written whole by every call: 1.6.0 keeps orders in their own records,
/// lib.rs:1643-1658 at cca18512). 1.6.0's guarded batch (upgrade.rs:170-189 at cca18512) gives the NEW code's
/// on_code_installed its own GAS_CODE_INSTALLED 5 (:39), weight 0, in the same receipt as UseGlobalContract and
/// migrate: short, the receipt fails and all three revert. Prints every receipt, the failures and the version after.
#[tokio::test]
async fn b2_hop_from_160_at_its_worst_state() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("b2hop-r1");
    let (acc, init) = c.signer_ta_on("b2hop", &s, "Near", &out("trading_account_v1_6_0")).await?;
    assert!(init.is_success());
    assert_eq!(env.config(&acc).await?["version"], "1.6.0");
    ceiling::seen_full(&env.worker, &acc).await?;
    let v170 = env.deploy_global(wasm("NT_ACCOUNT_WASM", "trading_account")).await?;
    set_code(env, &v170).await?;
    let mp = c.sign(&s, Standard::WebAuthn, &acc, json!([{"op": "upgrade", "code_hash": v170}])).await?;
    let r = c.submit(&acc, &mp).await?;
    let version = env.config(&acc).await?["version"].clone();
    println!(
        "B2 HOP 1.6.0 -> 1.7.0 at 256 seen ids: gas per receipt {:?}; failures {:?}; logs {:?}; version after {version}",
        gas_by_receipt(&r),
        r.receipt_failures(),
        r.logs()
    );
    assert_eq!(version, "1.7.0", "the hop at 1.6.0's worst state");
    assert!(logs_have(&r, "\"event\":\"upgrade_applied\""), "on_code_installed ran: {:?}", r.logs());
    let a: Value = env.worker.view(&acc, "get_auto_upgrade").await?.json()?;
    assert_eq!(a["installed"], json!(v170), "on_code_installed recorded the hash");
    Ok(())
}

/// C70-66, coverage: every older release we hold the bytes of, approved by the factory, through the signed `upgrade`:
/// a release on the list is refused by name, any other runs the batch and the old-code guard reverts it. The account
/// stays on 1.7.0 and a later release still installs. Prints the outcome per hash. NT_OLD_WASM_DIR adds code fetched
/// by hash.
#[tokio::test]
async fn c70_66_signed_upgrade_never_installs_an_older_release() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::p256("c7066p-r1");
    let acc = c.signer_ta("c7066p", &s, "Near").await?;
    for (name, code) in older_releases() {
        let h = env.deploy_global(code).await?;
        set_code(env, &h).await?;
        let mp = c.sign(&s, Standard::WebAuthn, &acc, json!([{"op": "upgrade", "code_hash": h}])).await?;
        let r = c.submit(&acc, &mp).await?;
        let version = env.config(&acc).await?["version"].clone();
        println!(
            "C70-66 signed door, {name} {h}: failures {:?}; version after {version}",
            r.receipt_failures()
        );
        assert_eq!(version, "1.7.0", "{name}: the signed door installed {version}");
        let failures = format!("{:?}", r.receipt_failures());
        assert!(
            failures.contains("E_EARLIER_RELEASE") || failures.contains("MethodNotFound"),
            "{name}: refused by name or reverted by the guard"
        );
        assert_eq!(env.global_hash(&acc).await?, None, "{name}: nothing installed");
    }
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    set_code(env, &v2).await?;
    c.run(&s, Standard::WebAuthn, &acc, json!({"op": "upgrade", "code_hash": v2})).await?;
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    Ok(())
}

/// C70-66, a measurement: the gas per receipt of the guarded doors installing a later release, on this build or on
/// NT_ACCOUNT_WASM (the parent's, to compare).
#[tokio::test]
#[ignore = "measurement: cargo test --test ta_owner_signed c70_66_doors_gas -- --ignored --nocapture [NT_ACCOUNT_WASM=<parent>]"]
async fn c70_66_doors_gas() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    set_code(env, &v2).await?;
    let s = Signer::p256("c7066g-r1");
    let acc = c.signer_ta("c7066g", &s, "Near").await?;
    let mp = c.sign(&s, Standard::WebAuthn, &acc, json!([{"op": "upgrade", "code_hash": v2}])).await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    println!("C70-66 gas, signed upgrade, later release: {:?}", gas_by_receipt(&r));
    let s = Signer::p256("c7066h-r1");
    let acc = c.signer_ta("c7066h", &s, "Near").await?;
    c.run(&s, Standard::WebAuthn, &acc, json!({"op": "set_auto_upgrade", "enabled": true})).await?;
    let poke =
        |m: &'static str| c.relayer.call(&acc, m).args_json(json!({})).gas(Gas::from_tgas(300)).transact();
    let r = okr(poke("schedule_auto_upgrade").await?)?;
    println!("C70-66 gas, schedule_auto_upgrade, later release: {:?}", gas_by_receipt(&r));
    let r = okr(poke("apply_auto_upgrade").await?)?;
    println!("C70-66 gas, apply_auto_upgrade, later release: {:?}", gas_by_receipt(&r));
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    Ok(())
}

/// owner-call.md row 22 on chain: a signed `call` whose gas the relayed receipt can't pass on is refused in
/// that receipt (`E_GAS`) with its nonce unused: relayed again with enough gas, the same payload runs.
#[tokio::test]
async fn v170_owner_call_signed_gas_keeps_the_nonce() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::ed25519("ocg-ed");
    let acc = c.signer_ta("ocg", &s, "Near").await?;
    let op = json!([{"op": "call", "receiver": env.wrap.id(), "method": "near_deposit", "args": "{}",
        "deposit": NEAR.to_string(), "gas": (150 * TGAS).to_string()}]);
    let mp = c.sign(&s, Standard::Nep413, &acc, op).await?;
    fails_with(&c.submit_gas(&acc, &mp, 100).await?, "E_GAS");
    let w0 = env.ft_balance(env.wrap.id(), &acc).await?;
    let r = okr(c.submit_gas(&acc, &mp, 300).await?)?;
    assert!(logs_have(&r, "\"event\":\"owner_call\""));
    env.worker.fast_forward(3).await?;
    assert_eq!(env.ft_balance(env.wrap.id(), &acc).await? - w0, NEAR, "the call ran: 1 N wrapped");
    Ok(())
}

/// C70-58: the signed door. (a device for `acc`, MEME bought, a sell's settle held live; the sell's status)
async fn live_sell_on(
    c: &Ctx,
    s: &Signer,
    acc: &AccountId,
) -> anyhow::Result<(Account, near_workspaces::operations::TransactionStatus)> {
    let env = &c.env;
    let k = SecretKey::from_random(KeyType::ED25519);
    c.run(s, Standard::Erc191, acc, json!({"op": "add_key", "public_key": k.public_key()})).await?;
    let device = Account::from_secret_key(acc.clone(), k, &env.worker);
    ok(env.exec(&device, acc, env.buy_ops(NEAR / 2, 1, true), "buy", NEAR).await?)?;
    ok(env.meme.call("hold_next").transact().await?)?;
    let amount = env.ft_balance(env.meme.id(), acc).await? / 8;
    let exp = env.now_ns().await? + 60_000_000_000;
    let tx = device
        .call(acc, "execute")
        .args_json(json!({"ops": env.sell_ops(amount, 1, false), "client_order_id": "s",
            "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    for _ in 0..1000 {
        if env.meme.view("held").await?.json::<u32>()? > 0 {
            return Ok((device, tx));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    anyhow::bail!("the sell never reached the hold")
}

async fn let_settle(c: &Ctx, tx: near_workspaces::operations::TransactionStatus) -> anyhow::Result<()> {
    ok(c.env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    ok(logged_event(&tx, "settled").await?)?;
    Ok(())
}

/// C70-58, R2-09 on the signed `upgrade`: refused at its entry under a live settle (`E_IN_FLIGHT`, the nonce unused), and
/// the same signature after the settle installs. 1.6.0 waited out the 100 blocks.
#[tokio::test]
async fn c70_58_signed_upgrade_waits_for_the_settle_and_no_longer() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::secp256k1("m-up");
    let acc = c.signer_ta("mup", &s, "Near").await?;
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    set_code(env, &v2).await?;
    let (_, tx) = live_sell_on(&c, &s, &acc).await?;
    let mp = c.sign(&s, Standard::Erc191, &acc, json!([{"op": "upgrade", "code_hash": v2}])).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_IN_FLIGHT");
    let_settle(&c, tx).await?;
    ok(c.submit(&acc, &mp).await?)?;
    assert_eq!(env.global_hash(&acc).await?, Some(v2));
    Ok(())
}

/// C70-58: the check in `on_upgrade_checked`: a door that found the account idle, then a fire that started before its
/// factory read came back: `upgrade_refused{in_flight}`, the code unchanged. The fire goes one block later each try: too
/// early the door is refused at its entry and tries again; the door's window (entry to callback) is two blocks wide, so
/// the first try past its entry lands inside it, never after it.
#[tokio::test]
async fn c70_58_signed_upgrade_callback_refuses_a_fire_that_started() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::secp256k1("m-cb");
    let acc = c.signer_ta("mcb", &s, "Near").await?;
    let v2 = env.deploy_global(wasm("NT_UPGRADE_WASM", "trading_account_upgrade_test")).await?;
    set_code(env, &v2).await?;
    let (device, tx) = live_sell_on(&c, &s, &acc).await?;
    let_settle(&c, tx).await?;
    env.worker.fast_forward(101).await?; // the buy's and the sell's windows on code that holds them to their height
    for i in 0..8 {
        let mp = c.sign(&s, Standard::Erc191, &acc, json!([{"op": "upgrade", "code_hash": v2}])).await?;
        ok(env.meme.call("hold_next").transact().await?)?;
        let amount = env.ft_balance(env.meme.id(), &acc).await? / 8;
        let exp = env.now_ns().await? + 60_000_000_000;
        let door = c
            .relayer
            .call(&acc, "owner_signed")
            .args_json(json!({"signed": mp}))
            .gas(Gas::from_tgas(300))
            .transact_async()
            .await?;
        let h = env.worker.view_block().await?.height();
        while env.worker.view_block().await?.height() < h + i {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let fire = device
            .call(&acc, "execute")
            .args_json(json!({"ops": env.sell_ops(amount, 1, false), "client_order_id": format!("r{i}"),
                "expires_at_ns": exp.to_string(), "max_in_yocto": NEAR.to_string()}))
            .gas(Gas::from_tgas(300))
            .transact_async()
            .await?;
        // the door's end: refused at its entry, refused by its callback, or installed
        let d = loop {
            if let std::task::Poll::Ready(r) = door.status().await? {
                if r.is_failure()
                    || logs_have(&r, "upgrade_refused")
                    || env.global_hash(&acc).await?.is_some()
                {
                    break r;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        anyhow::ensure!(env.global_hash(&acc).await?.is_none(), "installed under a fire: {:?}", d.logs());
        let refused = logs_have(&d, "\"reason\":\"in_flight\"");
        for _ in 0..1000 {
            if env.meme.view("held").await?.json::<u32>()? > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let_settle(&c, fire).await?;
        if refused {
            println!("the race fell the callback's way at try {i}: {:?}", d.logs());
            return Ok(());
        }
        env.worker.fast_forward(101).await?;
    }
    anyhow::bail!("the race never fell the callback's way in 8 tries")
}

/// C70-58: `release_lock` through the signed door (the summary names the op and the token); a lock younger than the door's
/// age is refused; an old one goes with `lock_released`; `E_NO_LOCK` when there is none. The lock is written directly: a
/// holder's real lock runs in v170_chains.rs.
#[tokio::test]
async fn c70_58_signed_release_lock() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::secp256k1("m-rl");
    let acc = c.signer_ta("mrl", &s, "Near").await?;
    let op = json!([{"op": "release_lock", "token": env.meme.id()}]);
    let mp = c.sign(&s, Standard::Erc191, &acc, op.clone()).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_NO_LOCK");
    let h = env.worker.view_block().await?.height();
    let key = [b"lk".as_slice(), env.meme.id().as_bytes()].concat();
    let rec = borsh::to_vec(&("gone".to_string(), h + 300))?;
    env.worker.patch_state(&acc, &key, &rec).await?;
    fails_with(&c.submit(&acc, &mp).await?, "E_LOCK_LIVE");
    env.worker.fast_forward(100).await?;
    let r = okr(c.submit(&acc, &mp).await?)?;
    assert!(logs_have(&r, "\"event\":\"lock_released\""), "{:?}", r.logs());
    assert!(logs_have(&r, &format!("release_lock {}", env.meme.id())), "{:?}", r.logs());
    assert!(logs_have(&r, "\"holder\":\"gone\""), "{:?}", r.logs());
    Ok(())
}

/// C70-40: `approve_builder` through `owner_signed` (ed25519, both standards an ed25519 owner signs with): the same
/// door as `owner_approve_builder`: the summary names the builder and the fee, the approval lands, 0 revokes, past
/// 1% is refused and leaves the payload's nonce unused. Red at bd70765ce: no such op (E_BAD_OPS / unknown variant).
#[tokio::test]
async fn v170_c70_40_approve_builder_signed_round_trip() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    for (label, std, home) in [("b40n", Standard::Nep413, "Near"), ("b40r", Standard::RawEd25519, "Solana")] {
        let s = Signer::ed25519(label);
        let acc = c.signer_ta(label, &s, home).await?;
        let op = json!([{"op": "approve_builder", "builder": c.bob.id(), "max_fee": 300}]);
        let mp = c.sign(&s, std, &acc, op).await?;
        let r = okr(c.submit_gas(&acc, &mp, 100).await?)?;
        println!("GAS approve_builder signed {label}: receipt {:.2} TGas", tgas(&r).0);
        assert!(logs_have(&r, &format!("approve_builder {} max_fee 300", c.bob.id())), "{:?}", r.logs());
        assert!(logs_have(&r, "\"event\":\"builder_approved\""), "{:?}", r.logs());
        let got: Vec<Value> = env.worker.view(&acc, "get_builders").await?.json()?;
        assert_eq!(got, vec![json!({"builder": c.bob.id(), "max_fee": 300})]);
        let over = json!([{"op": "approve_builder", "builder": c.bob.id(), "max_fee": 1_001}]);
        let mp = c.sign(&s, std, &acc, over).await?;
        fails_with(&c.submit(&acc, &mp).await?, "E_BUILDER_FEE");
        let off = json!([{"op": "approve_builder", "builder": c.bob.id(), "max_fee": 0}]);
        let mp = c.sign(&s, std, &acc, off).await?;
        ok(c.submit_gas(&acc, &mp, 100).await?)?;
        let got: Vec<Value> = env.worker.view(&acc, "get_builders").await?.json()?;
        assert!(got.is_empty(), "{got:?}");
    }
    Ok(())
}

/// Card queue-contract, the gas-fit pass (the 30% rule at the ceiling): `on_home_sent` (owner.rs `send_home`, budget
/// GAS_CALLBACK) for native NEAR and wNEAR home, signed (ed25519, an intents-home owner), at 1,024 stored orders
/// (copies of a worst-case-size order, 256 B trigger (the default max_trigger_meta)) and 256 seen ids of 64 B. A `GASFIT` row each
/// (tests/src/lib.rs `ceiling::row`); each is held to the gas it was given.
#[tokio::test]
async fn gas_fit_home_sent_at_the_ceiling() -> anyhow::Result<()> {
    let c = setup().await?;
    let env = &c.env;
    let s = Signer::ed25519("hc-raw");
    let acc = c.signer_ta("hceil", &s, "Solana").await?;
    env.root.transfer_near(&acc, NearToken::from_near(30)).await?.into_result()?;
    let k = SecretKey::from_random(KeyType::ED25519);
    c.run(&s, Standard::RawEd25519, &acc, json!({"op": "add_key", "public_key": k.public_key()})).await?;
    let device = Account::from_secret_key(acc.clone(), k, &env.worker);
    // one seen id for seen_full to find STATE's last field by
    ok(env.exec(&device, &acc, json!([{"NearDeposit": {"amount": "1000"}}]), "warm", NEAR).await?)?;
    let far = env.now_ns().await? + 30 * 3_600_000_000_000;
    let r = okr(device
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
    c.give_wnear(&acc, NEAR).await?;
    let state = "1,024 orders + 256 seen";
    for (what, token) in [("native NEAR home", Value::Null), ("wNEAR home", json!(env.wrap.id()))] {
        ceiling::orders_full(&env.worker, &acc, tpl, far).await?;
        ceiling::seen_full(&env.worker, &acc).await?;
        let op = json!([{"op": "withdraw_home", "token": token, "amount": (NEAR / 4).to_string()}]);
        let mp = c.sign(&s, Standard::RawEd25519, &acc, op).await?;
        let r = okr(c.submit(&acc, &mp).await?)?;
        let calls = ceiling::calls_on(&env.worker, &r, c.relayer.id(), &acc).await?;
        let h =
            calls.iter().find(|x| x.method == "on_home_sent").unwrap_or_else(|| panic!("{what}: {calls:?}"));
        let m = h.at_2mb(0);
        assert!(m.1 <= h.prepaid, "{what}: {:.2} used at 2 MB, given {:.2}", m.1, h.prepaid);
        ceiling::row(
            &format!("on_home_sent (signed withdraw_home, {what}), given {:.2}", h.prepaid),
            state,
            m,
            ceiling::gas_callback() as f64,
        );
    }
    Ok(())
}
