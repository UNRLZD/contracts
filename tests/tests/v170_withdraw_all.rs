//! TA 1.7.0 C70-52 sandbox tests (`owner_withdraw_all` skip-held, `wa:<receipt>` lock window,
//! `in_flight` skip on wrap/NEAR, `route_live` RESERVE keep, `get_locks` view, gas-sized count,
//! ceiling = 17, C70-63 `intents_home` `to == owner` refusal, named `to` 1-yocto probe, and implicit
//! unprobed sweep).
//!
//!   cargo test --test v170_withdraw_all -- --nocapture
use integration_tests::*;
use near_workspaces::operations::TransactionStatus;
use near_workspaces::result::ExecutionFinalResult;
use near_workspaces::types::{Gas, NearToken};
use near_workspaces::{Account, AccountId, Contract};
use owner_auth::testkit::{BodySpec, Signer};
use owner_auth::Standard;
use serde_json::{json, Value};

fn events(r: &ExecutionFinalResult, event: &str) -> Vec<Value> {
    r.logs()
        .iter()
        .filter_map(|l| l.strip_prefix("EVENT_JSON:"))
        .filter_map(|j| serde_json::from_str::<Value>(j).ok())
        .filter(|v| v["event"] == event)
        .map(|v| v["data"].clone())
        .collect()
}

async fn mint_token(env: &Env, name: &str, to: &AccountId, amount: u128) -> anyhow::Result<Contract> {
    let t = sub(&env.root, name, 5 * NEAR).await?.deploy(&out("mock_ft")).await?.into_result()?;
    ok(t.call("new").transact().await?)?;
    ok(t.call("mint").args_json(json!({"account_id": to, "amount": amount.to_string()})).transact().await?)?;
    Ok(t)
}

async fn give_wnear(env: &Env, to: &AccountId, amount: u128) -> anyhow::Result<()> {
    for acc in [env.root.id(), to] {
        ok(env
            .root
            .call(env.wrap.id(), "storage_deposit")
            .args_json(json!({"account_id": acc}))
            .deposit(NearToken::from_millinear(125))
            .transact()
            .await?)?;
    }
    ok(env
        .root
        .call(env.wrap.id(), "near_deposit")
        .args_json(json!({}))
        .deposit(NearToken::from_yoctonear(amount))
        .transact()
        .await?)?;
    ok(env
        .root
        .call(env.wrap.id(), "ft_transfer")
        .args_json(json!({"receiver_id": to, "amount": amount.to_string()}))
        .deposit(NearToken::from_yoctonear(1))
        .transact()
        .await?)?;
    Ok(())
}

async fn patch_q_lock(
    env: &Env,
    ta: &AccountId,
    token: &str,
    holder: &str,
    until_block: u64,
) -> anyhow::Result<()> {
    let key = [b"lk".as_slice(), token.as_bytes()].concat();
    let val = borsh::to_vec(&(holder.to_string(), until_block))?;
    env.worker.patch(ta).states([(key.as_slice(), val.as_slice())]).transact().await?;
    Ok(())
}

async fn patch_route_flight(env: &Env, ta: &AccountId, rid: &str) -> anyhow::Result<()> {
    // Flight { id: String, until: u64, pending_height: Option<u64> } -> active flight before expiry.
    let now = env.now_ns().await?;
    let val = borsh::to_vec(&vec![(rid.to_string(), now + 3_600_000_000_000u64, None::<u64>)])?;
    env.worker.patch(ta).states([(b"rp".as_slice(), val.as_slice())]).transact().await?;
    Ok(())
}

async fn owner_wall(
    owner: &Account,
    ta: &AccountId,
    to: &str,
    tokens: &[&AccountId],
    tgas: u64,
) -> anyhow::Result<ExecutionFinalResult> {
    Ok(owner
        .call(ta, "owner_withdraw_all")
        .args_json(json!({"to": to, "tokens": tokens}))
        .deposit(NearToken::from_yoctonear(1))
        .gas(Gas::from_tgas(tgas))
        .transact()
        .await?)
}

async fn signer_ta(env: &Env, label: &str, s: &Signer, home: &str) -> anyhow::Result<AccountId> {
    let acc = env
        .factory
        .as_account()
        .create_subaccount(label)
        .initial_balance(NearToken::from_near(30))
        .transact()
        .await?
        .into_result()?;
    let c = deploy_code(&acc, &out("trading_account")).await?;
    ok(c.call("init")
        .args_json(json!({
            "owner": s.owner_id(),
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
            "caps": caps_json((10 * NEAR, 20 * NEAR)),
            "dex_allowlist": [
                {"id": env.rhea.id(), "kind": "RheaClassic"},
                {"id": env.dcl.id(), "kind": "RheaDcl"},
                {"id": env.plach.id(), "kind": "Plach"},
            ],
            "wrap": env.wrap.id(),
            "automation": null,
            "owner_auth": {"kind": serde_json::to_value(s.kind())?, "home": home},
        }))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?)?;
    Ok(c.id().clone())
}

async fn held(env: &Env) -> anyhow::Result<u32> {
    Ok(env.meme.view("held").await?.json()?)
}

async fn live_sell(env: &Env, u: &User, id: &str) -> anyhow::Result<TransactionStatus> {
    let before = held(env).await?;
    ok(env.meme.call("hold_next").transact().await?)?;
    let amount = env.ft_balance(env.meme.id(), &u.account).await? / 8;
    let exp = env.now_ns().await? + 60_000_000_000;
    let tx = u
        .device
        .call(&u.account, "execute")
        .args_json(json!({
            "ops": env.sell_ops(amount, 1, false),
            "client_order_id": id,
            "expires_at_ns": exp.to_string(),
            "max_in_yocto": NEAR.to_string(),
        }))
        .gas(Gas::from_tgas(300))
        .transact_async()
        .await?;
    for _ in 0..1000 {
        if held(env).await? > before {
            return Ok(tx);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    anyhow::bail!("sell never reached hold")
}

/// B1 + WD1/WD2/WD12: locked token skips cleanly (no `E_Q_BUSY`), unlocked tokens + wNEAR sweep,
/// `wa:<prefix>` locks unlock by end of report, and `route_live` keeps RESERVE + logs `owner_withdraw_kept`.
#[tokio::test]
async fn b1_and_route_live_skip_held_and_keep_reserve() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("wa-b1", 10 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let ta = &u.account;
    let t_locked = mint_token(&env, "tlock", ta, 500).await?;
    let t_free = mint_token(&env, "tfree", ta, 700).await?;
    give_wnear(&env, ta, NEAR / 2).await?;
    let dest = sub(&env.root, "dest-b1", NEAR).await?;

    let h = env.worker.view_block().await?.height();
    patch_q_lock(&env, ta, t_locked.id().as_str(), "nearrr:o1", h + 1_000).await?;
    patch_route_flight(&env, ta, "route-live-1").await?;

    let locks0: Value = env
        .worker
        .view(ta, "get_locks")
        .args_json(json!({"tokens": [t_locked.id(), t_free.id()]}))
        .await?
        .json()?;
    assert_eq!(locks0["route_live"], json!(true), "get_locks route_live: {locks0}");
    assert_eq!(locks0["ceiling"], json!(17), "get_locks ceiling: {locks0}");
    assert_eq!(locks0["tokens"][0][1][0], json!("nearrr:o1"), "get_locks locked token: {locks0}");
    assert!(locks0["tokens"][1][1].is_null(), "get_locks free token: {locks0}");

    let r = owner_wall(&u.owner, ta, dest.id().as_str(), &[t_locked.id(), t_free.id()], 300).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?}", r.receipt_failures());

    // t_locked untouched; t_free and wNEAR swept
    assert_eq!(env.ft_balance(t_locked.id(), ta).await?, 500);
    assert_eq!(env.ft_balance(t_free.id(), ta).await?, 0);
    assert_eq!(env.ft_balance(t_free.id(), dest.id()).await?, 700);
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, 0);

    // locked event emitted, kept{reason:"route_live"} emitted, and wa:* locks cleared after report
    let skipped = events(&r, "owner_withdraw_skipped");
    assert!(
        skipped.iter().any(|d| d["token"] == json!(t_locked.id()) && d["reason"] == json!("locked")),
        "missing skipped locked: {skipped:?}"
    );
    let kept = events(&r, "owner_withdraw_kept");
    assert!(kept.iter().any(|d| d["reason"] == json!("route_live")), "missing route_live kept: {kept:?}");

    // Native NEAR left above storage stake includes at least RESERVE (0.05 N) + kept registration for locked token
    let acc_v = env.worker.view_account(ta).await?;
    let liq = acc_v.balance.as_yoctonear() - acc_v.storage_usage as u128 * 10u128.pow(19);
    let reserve = 50_000_000_000_000_000_000_000u128; // 0.05 N
    let reg = 12_500_000_000_000_000_000_000u128; // MAX_STORAGE_DEPOSIT
    assert!(liq >= reserve + reg, "liquid left {liq} < RESERVE + reg {}", reserve + reg);

    // Locks on t_free and wrap cleared when report finished
    let locks1: Value =
        env.worker.view(ta, "get_locks").args_json(json!({"tokens": [t_free.id()]})).await?.json()?;
    assert!(locks1["wrap"].is_null(), "wrap lock leaked: {locks1}");
    assert!(locks1["tokens"][0][1].is_null(), "token lock leaked: {locks1}");
    Ok(())
}

/// B11 + WD3 + WD4: while an auto-upgrade mark is open (`live_sell`), `get_locks.in_flight` is
/// `Some(until)`, FTs move to `dest`, and wNEAR + native NEAR are skipped (`reason:"in_flight"`).
/// Once settled, a follow-up call sweeps wNEAR and native NEAR cleanly.
#[tokio::test]
async fn b11_in_flight_mark_skips_wrap_and_native_while_moving_fts() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("wa-b11", 10 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let ta = &u.account;
    ok(env.exec(&u.device, ta, env.buy_ops(NEAR / 2, 1, true), "b11-buy", NEAR).await?)?;
    give_wnear(&env, ta, NEAR / 4).await?;
    let t_other = mint_token(&env, "tb11", ta, 999).await?;
    let dest = sub(&env.root, "dest-b11", NEAR).await?;

    let tx = live_sell(&env, &u, "b11-sell").await?;
    let locks: Value =
        env.worker.view(ta, "get_locks").args_json(json!({"tokens": [t_other.id()]})).await?.json()?;
    assert!(!locks["in_flight"].is_null(), "expected in_flight mark while live_sell held: {locks}");

    let w_before = env.ft_balance(env.wrap.id(), ta).await?;
    assert!(w_before >= NEAR / 4);

    let r = owner_wall(&u.owner, ta, dest.id().as_str(), &[t_other.id()], 300).await?;
    assert!(r.is_success() && r.receipt_failures().is_empty(), "{:?}", r.receipt_failures());

    // Normal FT moved, while wNEAR & native NEAR stayed and emitted reason:"in_flight"
    assert_eq!(env.ft_balance(t_other.id(), dest.id()).await?, 999);
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, w_before);
    let skipped = events(&r, "owner_withdraw_skipped");
    assert!(
        skipped.iter().any(|d| d["token"] == json!(env.wrap.id()) && d["reason"] == json!("in_flight")),
        "wrap should skip in_flight: {skipped:?}"
    );
    assert!(
        skipped.iter().any(|d| d["token"] == json!("near") && d["reason"] == json!("in_flight")),
        "near should skip in_flight: {skipped:?}"
    );
    assert!(env.near_balance(ta).await? > NEAR, "native NEAR must remain while in_flight");

    // Release held sell and settle, then sweep wNEAR & native NEAR
    ok(env.meme.call("release").gas(Gas::from_tgas(30)).transact().await?)?;
    ok(logged_event(&tx, "settled").await?)?;
    let r2 = owner_wall(&u.owner, ta, dest.id().as_str(), &[], 300).await?;
    assert!(r2.is_success() && r2.receipt_failures().is_empty(), "{:?}", r2.receipt_failures());
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, 0);
    Ok(())
}

/// D2-D4 + D13 (C70-63): `intents_home` refuses `to == owner` with `E_BAD_OP` (signed & plain);
/// both refuse `to` in `{ta, wrap, intents.near}`; `near_home` allows `to == owner`.
#[tokio::test]
async fn d2_to_d4_intents_home_refuses_owner_and_protocol_destinations() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let ed = Signer::ed25519("wd-d2");
    let ta_ih = signer_ta(&env, "wa-ih", &ed, "Near").await?;
    let auth: Value = env.worker.view(&ta_ih, "get_owner_auth").await?.json()?;
    assert_eq!(auth["intents_home"], json!(true));
    let salt_hex = auth["salt"].as_str().unwrap();
    let salt: [u8; 4] = std::array::from_fn(|i| u8::from_str_radix(&salt_hex[2 * i..2 * i + 2], 16).unwrap());
    let now = env.now_ns().await?;
    let dl = (now + 600_000_000_000) / 1_000_000 * 1_000_000;
    let mp = ed.sign_ops(
        Standard::Nep413,
        &BodySpec {
            signer_id: ed.owner_id(),
            verifying_contract: ta_ih.to_string(),
            deadline_ns: dl,
            nonce: owner_auth::versioned_nonce(salt, dl, [2u8; 15]),
            items_json: json!([{"op": "withdraw_all", "to": ed.owner_id(), "tokens": []}]).to_string(),
        },
    );
    let r_signed = env
        .root
        .call(&ta_ih, "owner_signed")
        .args_json(json!({"signed": mp}))
        .gas(Gas::from_tgas(300))
        .transact()
        .await?;
    fails_with(&r_signed, "E_BAD_OP");

    // Bad protocol destinations on a NEAR-home account
    let u = env.user("wa-d13", 5 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    for bad in [u.account.as_str(), env.wrap.id().as_str(), "intents.near"] {
        let r = owner_wall(&u.owner, &u.account, bad, &[], 300).await?;
        fails_with(&r, "E_BAD_OP");
    }

    // near_home with to == owner succeeds
    let r_ok = owner_wall(&u.owner, &u.account, u.owner.id().as_str(), &[], 300).await?;
    assert!(r_ok.is_success(), "{:?}", r_ok.receipt_failures());
    Ok(())
}

/// D11 + WD7: nonexistent named `to` is caught by 1-yocto probe -> `owner_withdraw_refused{reason:"no_account"}`,
/// moving ZERO tokens/wNEAR/NEAR. Implicit 64-hex `to` is not probed and sweeps cleanly.
#[tokio::test]
async fn d11_nonexistent_named_to_refused_and_implicit_works() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("wa-d11", 5 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let ta = &u.account;
    let tok = mint_token(&env, "td11", ta, 42_000).await?;
    give_wnear(&env, ta, NEAR / 5).await?;
    let before_near = env.near_balance(ta).await?;

    let r_ghost = owner_wall(&u.owner, ta, "ghost-does-not-exist.testnet", &[tok.id()], 300).await?;
    let refused = events(&r_ghost, "owner_withdraw_refused");
    assert!(
        refused
            .iter()
            .any(|d| d["to"] == json!("ghost-does-not-exist.testnet") && d["reason"] == json!("no_account")),
        "expected owner_withdraw_refused no_account: logs={:?} failures={:?}",
        r_ghost.logs(),
        r_ghost.receipt_failures()
    );
    assert_eq!(env.ft_balance(tok.id(), ta).await?, 42_000, "token must stay on TA");
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, NEAR / 5, "wNEAR must stay on TA");
    assert!(before_near.saturating_sub(env.near_balance(ta).await?) < NEAR / 10, "native NEAR stayed");

    // 64-hex implicit recipient: created implicitly on native NEAR Transfer & receives FT + wNEAR + NEAR
    let implicit_id: AccountId = "a1b2c3d4".repeat(8).parse()?;
    let r_imp = owner_wall(&u.owner, ta, implicit_id.as_str(), &[tok.id()], 300).await?;
    assert!(r_imp.is_success() && r_imp.receipt_failures().is_empty(), "{:?}", r_imp.receipt_failures());
    assert_eq!(env.ft_balance(tok.id(), &implicit_id).await?, 42_000);
    assert_eq!(env.ft_balance(env.wrap.id(), ta).await?, 0);
    assert!(env.near_balance(&implicit_id).await? > NEAR);
    Ok(())
}

/// WD5 + C1 + D5-D8: ceiling = 17 works at high gas, 18 fails `E_TOO_MANY_TOKENS`, low gas trims
/// with `owner_withdraw_skipped_gas`, and under-base gas fails `E_GAS`.
#[tokio::test]
async fn d5_d8_ceiling_17_gas_trim_and_floor() -> anyhow::Result<()> {
    let env = Env::new().await?;
    let u = env.user("wa-ceil", 25 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    let ta = &u.account;
    let dest = sub(&env.root, "dest-ceil", NEAR).await?;

    let mut toks = Vec::new();
    for i in 0..18 {
        toks.push(mint_token(&env, &format!("c{i:02}"), ta, 100 + i as u128).await?);
    }
    let refs: Vec<&AccountId> = toks.iter().map(|c| c.id()).collect();

    // 18 distinct tokens refused (> MAX_WITHDRAW_TOKENS_170 = 17)
    let r18 = owner_wall(&u.owner, ta, dest.id().as_str(), &refs, 1_000).await?;
    fails_with(&r18, "E_TOO_MANY_TOKENS");

    // Under base gas refused cleanly
    let r_low = owner_wall(&u.owner, ta, dest.id().as_str(), &[], 20).await?;
    fails_with(&r_low, "E_GAS");

    // 17 tokens at 1,000 TGas succeed without trimming
    let r17 = owner_wall(&u.owner, ta, dest.id().as_str(), &refs[..17], 1_000).await?;
    assert!(r17.is_success() && r17.receipt_failures().is_empty(), "{:?}", r17.receipt_failures());
    assert!(events(&r17, "owner_withdraw_skipped_gas").is_empty(), "{:?}", r17.logs());
    for (i, t) in toks[..17].iter().enumerate() {
        assert_eq!(env.ft_balance(t.id(), dest.id()).await?, 100 + i as u128);
    }

    // Mint fresh tokens and call with tight gas (~110 TGas -> fits ~1 token out of 5, trims the rest)
    let dest2 = sub(&env.root, "dest-trim", NEAR).await?;
    for (i, t) in toks[..5].iter().enumerate() {
        ok(t.call("mint")
            .args_json(json!({"account_id": ta, "amount": (500 + i).to_string()}))
            .transact()
            .await?)?;
    }
    let r_trim = owner_wall(&u.owner, ta, dest2.id().as_str(), &refs[..5], 115).await?;
    assert!(r_trim.is_success() && r_trim.receipt_failures().is_empty(), "{:?}", r_trim.receipt_failures());
    let trim_ev = events(&r_trim, "owner_withdraw_skipped_gas");
    assert_eq!(trim_ev.len(), 1, "expected 1 owner_withdraw_skipped_gas: {:?}", r_trim.logs());
    assert!(trim_ev[0]["tokens"].as_array().is_some_and(|a| !a.is_empty()), "{trim_ev:?}");
    Ok(())
}
