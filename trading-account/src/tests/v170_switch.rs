//! v1.7 (WP6s, C70-87; docs/contracts/1.7.0-plan.md "WP6s · One-call device switch" (1), (4)): `owner_switch_keys`
//! and the signed `SwitchKeys` op. Unit rows on the real entry points of both owner doors; the rows that need a real
//! AddKey/DeleteKey outcome or gas (the measured bound, a key already gone, a listed add on chain) are sandbox rows
//! (part 2). A child of tests/v160.rs: it shares its signed-door helpers.
use super::*;

/// The automation key and a second relayer role-set member (an install or a retirement in flight).
const AUTO: u8 = 200;
const PENDING: u8 = 201;

fn pk(i: u8) -> PublicKey {
    format!("ed25519:{}", near_sdk::bs58::encode([i; 32]).into_string()).parse().unwrap()
}

fn pks(r: impl IntoIterator<Item = u8>) -> Vec<PublicKey> {
    r.into_iter().map(pk).collect()
}

fn owner() -> Signer {
    Signer::secp256k1("o-k1")
}

/// A fresh account of a secp256k1 owner (both doors open), with an automation key and a pending relayer key.
fn account() -> TradingAccount {
    let c = signer_ta(&owner(), T0);
    env::storage_write(K_AUTOMATION, &near_sdk::borsh::to_vec(&pk(AUTO)).unwrap());
    env::storage_write(K_RELAYER_KEYS, &near_sdk::borsh::to_vec(&vec![pk(AUTO), pk(PENDING)]).unwrap());
    c
}

fn op(add: &[PublicKey], remove: &[PublicKey]) -> String {
    let s = |v: &[PublicKey]| v.iter().map(String::from).collect::<Vec<_>>();
    json!({"op": "switch_keys", "add": s(add), "remove": s(remove)}).to_string()
}

fn pred(c: &mut TradingAccount, add: &[PublicKey], remove: &[PublicKey]) -> String {
    at(TA, &owner().owner_id(), 1, T0);
    outcome(|| c.owner_switch_keys(add.to_vec(), remove.to_vec()))
}

/// `ops`, a JSON array, signed by the owner (nonce byte `rnd`) and relayed.
fn signed(c: &mut TradingAccount, ops: &str, rnd: u8) -> String {
    let s = owner();
    let mp =
        sign_with(&s, Standard::Erc191, TA, &s.owner_id(), salt_of(c), ops, T0, T0 + 60 * NS_PER_SEC, rnd);
    run_signed(c, TA, mp, T0)
}

/// The call on each door, each on a fresh account: (predecessor, signed). A refusal leaves no receipt and no key
/// event on either.
fn both(add: &[PublicKey], remove: &[PublicKey]) -> (String, String) {
    let mut r = vec![];
    for door in 0..2 {
        let mut c = account();
        r.push(if door == 0 {
            pred(&mut c, add, remove)
        } else {
            signed(&mut c, &format!("[{}]", op(add, remove)), 1)
        });
        if r[door] != "ok" {
            assert!(get_created_receipts().is_empty(), "door {door}: a promise before the refusal");
            assert!(!get_logs().iter().any(|l| l.contains("device_key")), "door {door}");
        }
    }
    (r[0].clone(), r[1].clone())
}

fn refused(add: &[PublicKey], remove: &[PublicKey], want: &str) {
    assert_eq!(
        both(add, remove),
        (want.to_string(), want.to_string()),
        "add {} remove {}",
        add.len(),
        remove.len()
    );
}

/// Plan (1): both lists empty is refused `E_OPS` (on both doors, before any promise).
#[test]
fn wp6s_empty_call_refused_e_ops() {
    refused(&[], &[], "E_OPS");
}

/// Plan (1): more than MAX_SWITCH_KEYS keys in all is refused `E_TOO_MANY_KEYS`; MAX_SWITCH_KEYS itself passes the
/// rule (`wp6s_bound_fits_both_doors` runs it).
#[test]
fn wp6s_over_the_bound_refused_e_too_many_keys() {
    let n = MAX_SWITCH_KEYS as u8;
    refused(&pks(1..=n + 1), &[], "E_TOO_MANY_KEYS");
    refused(&[], &pks(1..=n + 1), "E_TOO_MANY_KEYS");
    refused(&pks(1..=8), &pks(9..=n + 1), "E_TOO_MANY_KEYS");
}

/// Plan (1): a key twice in `add`, twice in `remove`, or in both is refused `E_DUP_KEY`.
#[test]
fn wp6s_duplicate_key_refused_e_dup_key() {
    refused(&pks([1, 2, 1]), &[], "E_DUP_KEY");
    refused(&[], &pks([3, 4, 4]), "E_DUP_KEY");
    refused(&pks([1, 2]), &pks([3, 2]), "E_DUP_KEY");
}

/// Plan (1): a switch never touches 24/7: a `remove` key that is the automation key (which `owner_remove_key`
/// revokes) or in the relayer role set, or an `add` key that is a relayer key, is refused `E_AUTOMATION_KEY`, before
/// any promise (the good add in front of it sends nothing either).
#[test]
fn wp6s_automation_or_relayer_key_refused_e_automation_key() {
    refused(&[], &pks([1, AUTO]), "E_AUTOMATION_KEY");
    refused(&[], &pks([1, PENDING]), "E_AUTOMATION_KEY");
    refused(&pks([1, PENDING]), &[], "E_AUTOMATION_KEY");
    refused(&pks([1, AUTO]), &pks([2]), "E_AUTOMATION_KEY");
}

/// Plan (1): the refusals apply in order: empty, then the bound, then duplicates, then the automation rule.
#[test]
fn wp6s_refusals_apply_in_order() {
    let n = MAX_SWITCH_KEYS as u8;
    // over the bound with a duplicate and the automation key in it
    let mut over = pks(1..=n);
    over.push(pk(AUTO));
    over.push(pk(1));
    refused(&[], &over, "E_TOO_MANY_KEYS");
    // a duplicated automation key
    refused(&[], &pks([AUTO, AUTO]), "E_DUP_KEY");
    refused(&pks([PENDING]), &pks([PENDING]), "E_DUP_KEY");
}

/// Each receipt of the last call as one line: `add <key>` (AddKey with DEVICE_METHODS, no allowance), `delete
/// <key>`, `<callback> <args>`; a batch joins its actions with " + ".
fn receipt_lines() -> Vec<String> {
    get_created_receipts()
        .iter()
        .map(|r| {
            assert_eq!(r.receiver_id, a(TA));
            r.actions
                .iter()
                .map(|x| match x {
                    MockAction::AddKeyWithFunctionCall { public_key, method_names, allowance, .. } => {
                        assert_eq!(method_names.join(","), DEVICE_METHODS);
                        assert!(allowance.is_none());
                        format!("add {public_key}")
                    }
                    MockAction::DeleteKey { public_key, .. } => format!("delete {public_key}"),
                    MockAction::FunctionCallWeight { method_name, args, .. } => {
                        let m = String::from_utf8(method_name.clone()).unwrap();
                        let s = match m.as_str() {
                            "on_keys_switched" => {
                                let (add, rem): (Vec<PublicKey>, Vec<PublicKey>) =
                                    near_sdk::borsh::from_slice(args).unwrap();
                                format!(r#"{{"add":{},"remove":{}}}"#, keys_json(&add), keys_json(&rem))
                            }
                            "on_keys_replaced" => {
                                let pks: Vec<PublicKey> = near_sdk::borsh::from_slice(args).unwrap();
                                format!(r#"{{"public_keys":{}}}"#, keys_json(&pks))
                            }
                            _ => String::from_utf8(args.clone()).unwrap(),
                        };
                        format!("{m} {s}")
                    }
                    x => panic!("{x:?}"),
                })
                .collect::<Vec<_>>()
                .join(" + ")
        })
        .collect()
}

fn keys_json(v: &[PublicKey]) -> String {
    serde_json::to_string(&v.iter().map(String::from).collect::<Vec<_>>()).unwrap()
}

/// Plan (1), merged (lead and CTO, 27 Nov 18:33Z): each key its own receipt (AddKey with DEVICE_METHODS per add,
/// DeleteKey per remove, adds first), so a key already gone fails only itself, and ONE callback for the call,
/// `on_keys_switched{add, remove}`: the key receipts + 1.
#[test]
fn wp6s_each_key_its_own_receipt_one_callback() {
    let mut c = account();
    let (add, remove) = (pks([1, 2]), pks([3]));
    assert_eq!(pred(&mut c, &add, &remove), "ok");
    let k = |i| String::from(&pk(i));
    assert_eq!(
        receipt_lines(),
        vec![
            format!("add {}", k(1)),
            format!("add {}", k(2)),
            format!("delete {}", k(3)),
            format!(r#"on_keys_switched {{"add":{},"remove":{}}}"#, keys_json(&add), keys_json(&remove)),
        ]
    );
    // the callback waits on every key receipt (the join), each key receipt on none; the mock numbers a receipt by its
    // place in the action log (near-vm-runner 0.37.4 mock_external.rs create_action_receipt), and each key receipt is
    // one CreateReceipt + one action: 0, 2, 4
    let deps: Vec<_> = get_created_receipts().iter().map(|r| r.receipt_indices.clone()).collect();
    assert_eq!(deps, vec![vec![], vec![], vec![], vec![0, 2, 4]]);
}

/// Plan (1), C70-87: both doors run one body, `switch_keys`: the same receipts, events and state for a switch, and
/// the same verdict for every refusal (the rows above run each on both doors).
#[test]
fn wp6s_both_doors_run_one_body() {
    for (add, remove) in [(pks([1, 2, 3]), pks([4, 5])), (vec![], pks([6])), (pks([7]), vec![])] {
        let mut p = account();
        let pe = effects(pred(&mut p, &add, &remove));
        let mut q = account();
        let qe = effects(signed(&mut q, &format!("[{}]", op(&add, &remove)), 1));
        assert_eq!(pe.0, "ok");
        assert_eq!(pe, qe);
        assert_eq!(
            serde_json::to_string(&p.get_config()).unwrap(),
            serde_json::to_string(&q.get_config()).unwrap()
        );
    }
}

/// CTO 19:15Z (2): `SwitchKeys` stands `alone` (the crate's rule for `upgrade` / `withdraw_all`), so its gas never
/// shares a payload with another op: alone it runs; two SwitchKeys ops, a key in two SwitchKeys ops (which E_DUP_KEY,
/// a per-op rule, never sees), or SwitchKeys beside any other op are refused `E_OPS`, by the call and by the view
/// `owner_signed_check` alike, before any promise. No app flow puts it beside another op (plan (3): "signed: one
/// payload, one SwitchKeys op"). Was: one op toward MAX_OPS, not alone (4 SwitchKeys ops ran, one beside a withdraw).
#[test]
fn wp6s_switch_keys_stands_alone() {
    let mut c = account();
    assert_eq!(signed(&mut c, &format!("[{}]", op(&pks([1]), &pks([11]))), 1), "ok");
    assert_eq!(get_created_receipts().len(), 3, "AddKey + DeleteKey + on_keys_switched");
    let other = [
        op(&pks([2]), &[]),
        op(&[], &pks([1])),
        r#"{"op":"withdraw","token":null,"amount":"1","to":"bob.near"}"#.into(),
        format!(r#"{{"op":"remove_key","public_key":"{}"}}"#, String::from(&pk(12))),
        format!(r#"{{"op":"upgrade","code_hash":"{H1}"}}"#),
        r#"{"op":"withdraw_all","to":"bob.near","tokens":[]}"#.into(),
    ];
    let s = owner();
    for (i, o) in other.iter().enumerate() {
        for ops in [format!("[{},{o}]", op(&pks([1]), &[])), format!("[{o},{}]", op(&pks([1]), &[]))] {
            let mut c = account();
            assert_eq!(signed(&mut c, &ops, 2 + i as u8), "E_OPS", "{ops}");
            assert!(get_created_receipts().is_empty(), "{ops}");
            let c = account();
            let mp = sign(&s, Standard::Erc191, TA, &c, &ops, T0);
            relayer(TA, T0);
            assert_eq!(outcome(|| drop(c.owner_signed_check(mp))), "E_OPS", "view: {ops}");
        }
    }
}

/// C70-15: the signed summary (event `owner_signed`, view `owner_signed_check`) names every added and removed key;
/// the first word is the op name.
#[test]
fn wp6s_summary_names_every_key() {
    let c = account();
    let s = owner();
    let k = |i| String::from(&pk(i));
    for (add, remove, want) in [
        (pks([1, 2]), pks([3]), format!("switch_keys add {},{} remove {}", k(1), k(2), k(3))),
        (vec![], pks([3, 4]), format!("switch_keys add none remove {},{}", k(3), k(4))),
        (pks([1]), vec![], format!("switch_keys add {} remove none", k(1))),
    ] {
        let mp = sign(&s, Standard::Erc191, TA, &c, &format!("[{}]", op(&add, &remove)), T0);
        relayer(TA, T0);
        assert_eq!(c.owner_signed_check(mp).ops, vec![want]);
    }
}

/// Brief item 7: the signed door's op rules (`check_signed`) know a switch's refusals, so the simulate view
/// `owner_signed_check`, which runs no body, refuses what `owner_signed` refuses.
#[test]
fn wp6s_signed_check_refuses_what_the_call_refuses() {
    let s = owner();
    let n = MAX_SWITCH_KEYS as u8;
    for (add, remove, want) in [
        (vec![], vec![], "E_OPS"),
        (pks(1..=n + 1), vec![], "E_TOO_MANY_KEYS"),
        (pks([1]), pks([1]), "E_DUP_KEY"),
        (vec![], pks([AUTO]), "E_AUTOMATION_KEY"),
        (pks([PENDING]), vec![], "E_AUTOMATION_KEY"),
    ] {
        let c = account();
        let mp = sign(&s, Standard::Erc191, TA, &c, &format!("[{}]", op(&add, &remove)), T0);
        relayer(TA, T0);
        assert_eq!(outcome(|| drop(c.owner_signed_check(mp))), want);
    }
}

/// The predecessor door is an owner door: owner + 1 yocto (as every `owner_*`); the relayer or the account itself
/// is not the owner.
#[test]
fn wp6s_predecessor_door_is_an_owner_door() {
    let mut c = account();
    for (p, dep, want) in
        [("mallory.near", 1, "E_NOT_OWNER"), (TA, 1, "E_NOT_OWNER"), (RELAYER, 1, "E_NOT_OWNER")]
    {
        at(TA, p, dep, T0);
        assert_eq!(outcome(|| c.owner_switch_keys(pks([1]), vec![])), want, "{p}");
    }
    at(TA, &owner().owner_id(), 0, T0);
    assert_eq!(outcome(|| c.owner_switch_keys(pks([1]), vec![])), "E_ONE_YOCTO");
    assert!(get_created_receipts().is_empty());
}

/// CTO 27 Nov 10:06Z: no device key can reach either owner door: DEVICE_METHODS (what every device key added by
/// `add_key` and by a switch may call) holds neither `owner_signed` nor `owner_switch_keys`. The "who submits"
/// argument of plan (1) rests on it; red if either is ever added.
#[test]
fn wp6s_device_methods_reach_neither_owner_door() {
    let m: Vec<&str> = DEVICE_METHODS.split(',').collect();
    for door in ["owner_signed", "owner_switch_keys"] {
        assert!(!m.contains(&door), "{door} in DEVICE_METHODS");
    }
}

/// Protocol 86's fee table (near-parameters 0.37.4), the one every gas row of this file runs on.
fn fees86() -> near_sdk::RuntimeFeesConfig {
    (*near_parameters::RuntimeConfigStore::new(None).get_config(86).fees).clone()
}

/// A callback context at the account with `gas` prepaid and these promise results, on protocol 86's fees.
fn cb(gas: u64, results: Vec<PromiseResult>) {
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(a(TA))
            .predecessor_account_id(a(TA))
            .signer_account_id(a(TA))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .storage_usage(100_000)
            .prepaid_gas(Gas::from_gas(gas))
            .build(),
        near_sdk::test_vm_config(),
        fees86(),
        Default::default(),
        results,
    );
}

fn ok_() -> PromiseResult {
    PromiseResult::Successful(vec![])
}

fn key_logs() -> Vec<String> {
    get_logs().into_iter().filter(|l| l.contains("\"event\":\"device_key_")).collect()
}

fn added(i: u8, replaced: bool, ok: bool) -> String {
    format!(
        r#"EVENT_JSON:{{"standard":"nttrade","version":"1","event":"device_key_added","data":{{"public_key":"{}","replaced":{replaced},"ok":{ok}}}}}"#,
        String::from(&pk(i))
    )
}

fn removed(i: u8, ok: bool) -> String {
    format!(
        r#"EVENT_JSON:{{"standard":"nttrade","version":"1","event":"device_key_removed","data":{{"public_key":"{}","ok":{ok}}}}}"#,
        String::from(&pk(i))
    )
}

/// CTO 18:33Z row 1 + lead row: one add fails (a listed key) and one remove fails (a key already gone) while the
/// others land: `on_keys_switched` gives each key the event of its own result, in key order, and every event equals
/// what the per-key callbacks (`on_key_added` -> `on_key_replaced`, `on_key_removed`) emit for the same keys and
/// results.
#[test]
fn wp6s_merged_events_match_the_per_key_events_in_order() {
    let (add, remove) = (pks([1, 2, 3]), pks([4, 5]));
    // the per-key callbacks of the single-key doors
    let mut c = account();
    let mut per_key = vec![];
    for (i, r) in [(1u8, ok_()), (2, PromiseResult::Failed), (3, ok_())] {
        cb(GAS_KEY_ADDED_CB, vec![r]);
        c.on_key_added(pk(i));
        per_key.extend(key_logs());
        if i == 2 {
            cb(GAS_KEY_CB, vec![ok_()]);
            c.on_key_replaced(pk(2));
            per_key.extend(key_logs());
        }
    }
    for (i, r) in [(4u8, ok_()), (5, PromiseResult::Failed)] {
        cb(GAS_KEY_CB, vec![r]);
        c.on_key_removed(pk(i));
        per_key.extend(key_logs());
    }
    // the merged callback, same keys and results
    let mut m = account();
    cb(keys_switched_gas(3, 2), vec![ok_(), PromiseResult::Failed, ok_(), ok_(), PromiseResult::Failed]);
    m.on_keys_switched(add, remove);
    let first = key_logs();
    assert_eq!(
        first,
        vec![added(1, false, true), added(3, false, true), removed(4, true), removed(5, false)]
    );
    cb(keys_cb_gas(1), vec![ok_()]);
    m.on_keys_replaced(pks([2]));
    let mut merged = [first, key_logs()].concat();
    assert_eq!(merged.last().unwrap(), &added(2, true, true));
    merged.sort();
    per_key.sort();
    assert_eq!(merged, per_key);
}

/// Lead row: a removed key already gone fails only itself: its `device_key_removed{ok: false}`, every other key's
/// event ok, and no replace (no add failed).
#[test]
fn wp6s_a_removed_key_already_gone_fails_only_itself() {
    let mut c = account();
    cb(keys_switched_gas(1, 3), vec![ok_(), ok_(), PromiseResult::Failed, ok_()]);
    c.on_keys_switched(pks([1]), pks([2, 3, 4]));
    assert_eq!(
        key_logs(),
        vec![added(1, false, true), removed(2, true), removed(3, false), removed(4, true)]
    );
    assert!(get_created_receipts().is_empty());
}

/// CTO 19:15Z (1): each listed add (its AddKey failed) is replaced in its OWN receipt, a DeleteKey + AddKey
/// (DEVICE_METHODS) batch of that key alone, and every replace receipt is joined under ONE `on_keys_replaced`
/// naming them in order: a switch with listed adds is the key receipts + 1 callback + 1 replace receipt per listed
/// add + 1 callback. Was one batch for all listed keys (one key's failure failed every key's replace).
#[test]
fn wp6s_each_listed_add_its_own_replace_receipt() {
    let mut c = account();
    cb(keys_switched_gas(3, 1), vec![PromiseResult::Failed, ok_(), PromiseResult::Failed, ok_()]);
    c.on_keys_switched(pks([1, 2, 3]), pks([4]));
    let k = |i| String::from(&pk(i));
    assert_eq!(
        receipt_lines(),
        vec![
            format!("delete {} + add {}", k(1), k(1)),
            format!("delete {} + add {}", k(3), k(3)),
            format!(r#"on_keys_replaced {{"public_keys":{}}}"#, keys_json(&pks([1, 3]))),
        ]
    );
    // the callback waits on both replace receipts (CreateReceipt + 2 actions each: action-log places 0 and 3)
    let deps: Vec<_> = get_created_receipts().iter().map(|r| r.receipt_indices.clone()).collect();
    assert_eq!(deps, vec![vec![], vec![], vec![0, 3]]);
    assert_eq!(key_logs(), vec![added(2, false, true), removed(4, true)], "the replaced report later");
}

/// CTO 19:15Z (1a): of 3 listed adds, the 2nd's replace fails (its AddKey short of storage balance): the other two
/// are replaced, and each key's event is its own receipt's result, in order; the contract writes nothing and sends
/// nothing. Each replace is one receipt, so it lands whole or not at all: after it the account's key list holds keys
/// 1 and 3 as FunctionCall keys with DEVICE_METHODS, and key 2 exactly as it was before the switch (its DeleteKey
/// reverted with its AddKey), never deleted without its re-add. Every replace failing changes nothing either. The key
/// list itself is a sandbox read (part 2).
#[test]
fn wp6s_a_failed_replace_fails_only_its_key() {
    for (results, want) in [
        (
            vec![ok_(), PromiseResult::Failed, ok_()],
            vec![added(1, true, true), added(2, true, false), added(3, true, true)],
        ),
        (
            vec![PromiseResult::Failed, PromiseResult::Failed, PromiseResult::Failed],
            vec![added(1, true, false), added(2, true, false), added(3, true, false)],
        ),
    ] {
        let mut c = account();
        cb(keys_cb_gas(3), results);
        let before = (serde_json::to_string(&c.get_config()).unwrap(), env::storage_usage());
        c.on_keys_replaced(pks([1, 2, 3]));
        assert_eq!(key_logs(), want);
        assert!(get_created_receipts().is_empty());
        assert_eq!((serde_json::to_string(&c.get_config()).unwrap(), env::storage_usage()), before);
    }
}

/// Value at ceiling: each callback emits every key's event at MAX_SWITCH_KEYS, with the longest key kind (secp256k1,
/// 64 B), inside protocol 86's log limits (near-parameters 0.37.4 parameters.snap: max_number_logs 100,
/// max_total_log_length 16,384 B): 32 landed adds, 32 removes, 32 replaced keys.
#[test]
fn wp6s_events_at_the_bound_fit_the_log_limits() {
    let n = MAX_SWITCH_KEYS;
    let long = |i: u8| -> PublicKey {
        format!("secp256k1:{}", near_sdk::bs58::encode([i; 64]).into_string()).parse().unwrap()
    };
    let keys: Vec<PublicKey> = (1..=n as u8).map(long).collect();
    let fits = |logs: &[String]| {
        let bytes: usize = logs.iter().map(String::len).sum();
        assert!(logs.len() <= 100 && bytes <= 16_384, "{} logs, {bytes} B", logs.len());
        bytes
    };
    for (add, remove) in [(keys.clone(), vec![]), (vec![], keys.clone())] {
        let what = format!("add {} remove {}", add.len(), remove.len());
        let mut c = account();
        cb(keys_switched_gas(add.len() as u64, remove.len() as u64), (0..n).map(|_| ok_()).collect());
        c.on_keys_switched(add, remove);
        assert_eq!(key_logs().len(), n, "{what}");
        println!("WP6S_LOGS on_keys_switched {what}: {} B", fits(&get_logs()));
    }
    let mut c = account();
    cb(keys_cb_gas(n as u64), (0..n).map(|_| ok_()).collect());
    c.on_keys_replaced(keys);
    assert_eq!(key_logs().len(), n);
    println!("WP6S_LOGS on_keys_replaced {n} keys: {} B", fits(&get_logs()));
}

/// After a GasExceeded the mock panics on `used_gas` too: TGas used by a call that returned `r`.
fn used(r: &str) -> f64 {
    if r == "ok" {
        env::used_gas().as_gas() as f64 / 1e12
    } else {
        f64::NAN
    }
}

/// `pred` calling with `deposit` at 300 TGas, on protocol 86's fees.
fn at_fees(pred: &str, deposit: u128) {
    let fees = fees86();
    testing_env!(
        VMContextBuilder::new()
            .current_account_id(a(TA))
            .predecessor_account_id(a(pred))
            .signer_account_id(a(pred))
            .attached_deposit(NearToken::from_yoctonear(deposit))
            .account_balance(NearToken::from_yoctonear(10 * NEAR))
            .block_timestamp(T0)
            .storage_usage(100_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build(),
        near_sdk::test_vm_config(),
        fees,
        Default::default(),
        vec![],
    );
}

/// Each door's call of `add` + `remove` on a fresh account: (verdict, TGas used) for the predecessor door, then the
/// signed one (one SwitchKeys op).
fn doors_gas(add: &[PublicKey], remove: &[PublicKey]) -> [(String, f64); 2] {
    let mut c = account();
    at_fees(&owner().owner_id(), 1);
    let p = outcome(|| c.owner_switch_keys(add.to_vec(), remove.to_vec()));
    let p = (p.clone(), used(&p));
    let mut c = account();
    let mp = sign(&owner(), Standard::Erc191, TA, &c, &format!("[{}]", op(add, remove)), T0);
    at_fees(RELAYER, 0);
    let s = outcome(|| c.owner_signed(mp));
    let s = (s.clone(), used(&s));
    [p, s]
}

/// Plan (1) and CTO 19:15Z (1b): MAX_SWITCH_KEYS keys in one call (8 adds, the signer's per-account cap, + 24
/// removes, 8 devices x 3 keys; and all 32 as adds or as removes) and 3 + 6, on both doors at 300 TGas, the signed
/// one within the payload's 4,096 B, on protocol 86's fees, on the WORST path: every add fails and is replaced. Each
/// door attaches every callback's static gas up front, so its used gas is the whole path's budget, and must be at
/// most half the call's (150 TGas); then `on_keys_switched` runs at its static gas alone with every add failed (it
/// sends one replace receipt per add + `on_keys_replaced`), and `on_keys_replaced` at its static gas alone with every
/// replace's result. Printed with `--nocapture`. Was RED with per-key callbacks (GasExceeded: 36.36 TGas static per
/// add, 13.18 per remove, 607 for 8 + 24); near-sdk's default mock table (RuntimeFeesConfig::test) still prices each
/// joined receipt's data receipt at the pre-48 9.39 TGas (protocol 86: 0.073), so these rows use protocol 86's. Mock
/// gas: no wasm execution or loading beyond the static budgets; the sandbox row is contracts/tests/tests/v170_switch.rs
/// `wp6s_sandbox_gas_at_the_bound`.
#[test]
fn wp6s_bound_fits_both_doors() {
    let n = MAX_SWITCH_KEYS as u8;
    for (add, remove) in [
        (pks([1]), vec![]),
        (vec![], pks([1])),
        (pks(1..=3), pks(4..=9)),
        (pks(1..=8), pks(9..=n)),
        (pks(1..=n), vec![]),
        (vec![], pks(1..=n)),
    ] {
        let (a_, r_) = (add.len() as u64, remove.len() as u64);
        let what = format!("add {a_} remove {r_}");
        let [p, s] = doors_gas(&add, &remove);
        assert_eq!((p.0.as_str(), s.0.as_str()), ("ok", "ok"), "{what}");
        assert!(
            p.1 <= 150.0 && s.1 <= 150.0,
            "{what}: MAX_SWITCH_KEYS's rule, at most half the call's budget"
        );
        // the worst path: every add listed, so failed, and replaced
        let mut c = account();
        let results = add.iter().map(|_| PromiseResult::Failed).chain(remove.iter().map(|_| ok_())).collect();
        cb(keys_switched_gas(a_, r_), results);
        let sw = outcome(|| c.on_keys_switched(add.clone(), remove.clone()));
        let sw_gas = used(&sw);
        assert_eq!(
            (sw.as_str(), get_created_receipts().len()),
            ("ok", if a_ > 0 { a_ as usize + 1 } else { 0 }),
            "{what}"
        );
        let (rp, rp_gas) = if a_ > 0 {
            cb(keys_cb_gas(a_), add.iter().map(|_| ok_()).collect());
            let r = outcome(|| c.on_keys_replaced(add.clone()));
            let g = used(&r);
            (r, g)
        } else {
            ("ok".into(), 0.0)
        };
        assert_eq!(rp, "ok", "{what}");
        println!(
            "WP6S_GAS {what}, every add replaced: predecessor {:.2} TGas, signed {:.2} TGas (of 300) | \
             on_keys_switched {sw_gas:.2} of {:.2} static | on_keys_replaced {rp_gas:.2} of {:.2} static",
            p.1,
            s.1,
            keys_switched_gas(a_, r_) as f64 / 1e12,
            if a_ > 0 { keys_cb_gas(a_) as f64 / 1e12 } else { 0.0 }
        );
    }
}

/// Plan (1): MAX_SWITCH_KEYS itself passes every rule (gas aside, `wp6s_bound_fits_both_doors`): the body's checks,
/// and the signed door's, where a 32-key op fits the payload's 4,096 B and the view names every key.
#[test]
fn wp6s_the_bound_itself_passes_the_rules() {
    let n = MAX_SWITCH_KEYS as u8;
    let (add, remove) = (pks(1..=8), pks(9..=n));
    let c = account();
    assert_eq!(outcome(|| c.check_switch(&add, &remove)), "ok");
    let s = owner();
    let mp = sign(&s, Standard::Erc191, TA, &c, &format!("[{}]", op(&add, &remove)), T0);
    relayer(TA, T0);
    let ops = c.owner_signed_check(mp).ops;
    assert_eq!(ops.len(), 1);
    assert!(ops[0].starts_with("switch_keys add "));
    assert_eq!(ops[0].matches("ed25519:").count(), MAX_SWITCH_KEYS);
}
