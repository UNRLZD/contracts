//! The harness's staged publishing (docs/contracts/ta-170-size-feasibility.md §7 item 3): a
//! trading-account wasm past one transaction (max_transaction_size 1,572,864 B, protocol 86) is
//! published as global code, and deployed as an account's own code, through the same harness
//! functions every sandbox test uses (`publish_global`, `deploy_code`), and runs.
use integration_tests::*;
use near_workspaces::types::{Gas, NearToken};
use serde_json::json;

/// The 1.7.0 size target (build.sh, lib.rs WASM_MAX_BYTES): past one transaction.
const PADDED: usize = 2_000_000;
const MAX_TRANSACTION_SIZE: usize = 1_572_864;

fn leb(mut n: usize) -> Vec<u8> {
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
}

/// `wasm` with one custom section appended so it is exactly `len` bytes. A custom section changes
/// no behaviour (only the hash and the bytes a call loads).
fn padded(wasm: &[u8], len: usize) -> Vec<u8> {
    let name = b"nt-pad";
    let name_hdr = leb(name.len());
    for payload in (0..=len.saturating_sub(wasm.len())).rev() {
        let body_len = name_hdr.len() + name.len() + payload;
        let sec_len = 1 + leb(body_len).len() + body_len;
        if wasm.len() + sec_len == len {
            let mut out = Vec::with_capacity(len);
            out.extend_from_slice(wasm);
            out.push(0u8);
            out.extend_from_slice(&leb(body_len));
            out.extend_from_slice(&name_hdr);
            out.extend_from_slice(name);
            out.resize(len, 0u8);
            return out;
        }
        if wasm.len() + sec_len < len {
            break;
        }
    }
    panic!("no padding reaches {len} B");
}

#[tokio::test]
async fn a_trading_account_past_one_transaction_publishes_deploys_and_runs() -> anyhow::Result<()> {
    let code = padded(&out("trading_account"), PADDED);
    assert_eq!(code.len(), PADDED);
    assert!(code.len() > MAX_TRANSACTION_SIZE + 4_096, "the test wasm must not fit one transaction");

    // global code through the harness's one path (Env publishes the account code with it)
    let env = Env::new_with(Some(code.clone()), None).await?;
    assert_eq!(env.code_hash, code_hash(&code));

    // control: the one-transaction form can't carry it (refused before or by the protocol)
    let one_tx =
        env.deployer.call("deploy").args_borsh(code.clone()).gas(Gas::from_tgas(300)).transact().await;
    assert!(one_tx.as_ref().map_or(true, |r| r.is_failure()), "a one-tx publish of {PADDED} B went through");

    // a factory-made account runs on it: init (in create_account), then a real Rhea buy
    let u = env.user("big", 5 * NEAR, (2 * NEAR, 5 * NEAR)).await?;
    assert_eq!(env.global_hash(&u.account).await?, Some(code_hash(&code)));
    let amount = NEAR / 2;
    let quote = env.expected_out(env.wrap.id(), amount, env.meme.id()).await?;
    let r = okr(env
        .exec(
            &u.device,
            &u.account,
            env.buy_ops(amount, quote * 99 / 100, true),
            "big-1",
            amount + fee(amount) + STORAGE,
        )
        .await?)?;
    assert!(r.logs().iter().any(|l| l.contains("\"event\":\"settled\"")), "settled: {:?}", r.logs());
    assert!(env.ft_balance(env.meme.id(), &u.account).await? >= quote * 99 / 100);

    // the plain-deploy path: the same wasm as an account's own code, then init and a call
    let acc =
        env.root.create_subaccount("direct").initial_balance(NearToken::from_near(40)).transact().await?;
    let acc = acc.into_result()?;
    let c = deploy_code(&acc, &code).await?;
    let on_chain = c.view_code().await?;
    assert_eq!(on_chain.len(), PADDED);
    assert_eq!(code_hash(&on_chain), code_hash(&code));
    // the stager left no key behind (its chunks went before the deploy; it never writes STATE)
    assert!(c.view_state().await?.is_empty(), "staging left state on the account");
    let owner = sub(&env.root, "direct-owner", 2 * NEAR).await?;
    ok(c.call("init")
        .args_json(json!({
            "owner": owner.id(),
            "fee_config": {"fee_bps": FEE_BPS, "fee_recipient": env.fees.id()},
            "caps": caps_json((NEAR, 2 * NEAR)),
            "dex_allowlist": [{"id": env.rhea.id(), "kind": "RheaClassic"}],
            "wrap": env.wrap.id(),
        }))
        .gas(Gas::from_tgas(100))
        .transact()
        .await?)?;
    let cfg: serde_json::Value = c.view("get_config").await?.json()?;
    assert_eq!(cfg["owner"], json!(owner.id()), "{cfg}");
    Ok(())
}

/// UNR-E-03 (Round 5 High): `global_deployer::deploy` enforces `only_self()` so no stranger can
/// burn deployer NEAR via `deploy_global_contract`, and `publish` removes all staged chunk keys
/// (`c<0..n>`) to reclaim temporary staging storage stake.
#[tokio::test]
async fn unr_e_03_global_deployer_only_self_and_publish_reclaims_chunks() -> anyhow::Result<()> {
    let worker = near_workspaces::sandbox().await?;
    let root = worker.root_account()?;
    let deployer = root
        .create_subaccount("r5dep")
        .initial_balance(NearToken::from_near(20))
        .transact()
        .await?
        .into_result()?
        .deploy(&out("global_deployer"))
        .await?
        .into_result()?;
    let stranger = root
        .create_subaccount("r5stranger")
        .initial_balance(NearToken::from_near(2))
        .transact()
        .await?
        .into_result()?;

    let before = worker.view_account(deployer.id()).await?.balance.as_yoctonear();
    let junk = vec![0x42u8; 50_000];
    let attack = stranger
        .call(deployer.id(), "deploy")
        .args_borsh((junk,))
        .gas(Gas::from_tgas(150))
        .transact()
        .await?;
    assert!(attack.is_failure(), "stranger call to global_deployer::deploy must fail");
    let err = format!("{:?}", attack.failures());
    assert!(err.contains("E_SELF"), "expected E_SELF, got {err}");
    let after = worker.view_account(deployer.id()).await?.balance.as_yoctonear();
    assert!(after >= before, "deployer balance must not be burned (before={before}, after={after})");

    // Authorized self publish via staged chunks succeeds AND deletes all staged chunk keys.
    let small_wasm = out("mock_ft");
    let hash = publish_global(&deployer, &small_wasm).await?;
    assert_eq!(hash, code_hash(&small_wasm));
    assert!(
        deployer.view_state().await?.is_empty(),
        "publish must remove all c<0..n> chunk keys to reclaim temporary staging stake"
    );
    Ok(())
}

/// Every sandbox test publishes trading-account code through the harness's staged path: no test
/// calls the one-transaction `deploy` method (the ignored testnet tool excepted: it runs against
/// testnet, where this lane writes nothing), and every plain `Account::deploy` carries a wasm that
/// is not the trading account (the factory is gated at one transaction by build.sh; the mocks are
/// small). A new plain deploy must be added here with its reason, or go through `deploy_code`.
#[test]
fn every_sandbox_publish_goes_through_the_staged_harness() {
    let dir = env!("CARGO_MANIFEST_DIR");
    // the arguments a plain deploy may carry (none is trading-account code)
    let allowed = [
        "out(\"global_deployer\")",
        "out(\"mock_ft\")",
        "out(\"mock_plach\")",
        "out(\"gas_burner\")",
        // v170_owner.rs, v170_fires.rs: contracts/mocks/mock-venue (a test venue + NEP-141, built by build.sh)
        "out(\"mock_venue\")",
        // v170_adapter.rs: contracts/mocks/mock-adapter (an off-chain route adapter mock, built by build.sh)
        "out(\"mock_adapter\")",
        "out(\"factory\")",
        "out(\"factory_v1_4_1\")",
        // src/lib.rs: the factory wasm (Env::new_with's `factory_wasm`)
        "factory_code",
        // v170_config.rs, v170_frozen.rs: mock factories
        "mock",
        "mock_factory(raw)",
        // v170_fleet.rs: a hand-built wasm whose one view returns the census JSON (no trading-account code)
        "mock_factory(raw.to_string().as_bytes())",
        // factory_v13.rs, factory_check.rs: the pinned mainnet factory 1.3.0 (`mainnet_code`, hash-checked)
        "factory_130",
    ];
    let mut files: Vec<String> = vec![format!("{dir}/src/lib.rs")];
    for d in [format!("{dir}/tests"), format!("{dir}/tests/venues_common")] {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "rs") {
                files.push(p.to_string_lossy().into_owned());
            }
        }
    }
    let mut bad = vec![];
    let mut seen_deploys = 0;
    for f in &files {
        if f.ends_with("/testnet_e2e.rs") || f.ends_with("/harness_staged.rs") {
            continue;
        }
        let s = std::fs::read_to_string(f).unwrap();
        if s.contains("\"deploy\")") {
            bad.push(format!("{f}: calls the one-transaction `deploy` (use publish_global)"));
        }
        for (i, _) in s.match_indices(".deploy(&") {
            let rest = &s[i + ".deploy(&".len()..];
            // the argument up to the matching parenthesis
            let mut depth = 0;
            let end = rest
                .char_indices()
                .find(|(_, c)| match c {
                    '(' => {
                        depth += 1;
                        false
                    }
                    ')' if depth == 0 => true,
                    ')' => {
                        depth -= 1;
                        false
                    }
                    _ => false,
                })
                .map(|(j, _)| j)
                .unwrap();
            let arg = rest[..end].trim();
            seen_deploys += 1;
            if arg == "factory_130" {
                assert!(
                    s.contains("mainnet_code(\"trade.unrlzd.near\")")
                        && s.contains("const FACTORY_130_HASH: &str = \"4Ui31XRhDrQQafyETqbhcbxTPkCdx6e4UT7ntrSpaMnC\";"),
                    "{f}: `factory_130` is no longer the pinned mainnet factory 1.3.0"
                );
            }
            if !allowed.contains(&arg) {
                bad.push(format!(
                    "{f}: plain deploy of `{arg}` (trading-account code goes through deploy_code)"
                ));
            }
        }
    }
    assert!(seen_deploys > 30, "the scan found only {seen_deploys} deploys: is it reading the tests?");
    assert!(bad.is_empty(), "{bad:#?}");
}
