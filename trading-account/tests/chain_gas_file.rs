//! X70-20 / X70-11: contracts/ta-chain-gas.json holds the Chain gas of every deployable TA version, which the
//! signer, the trade core and the executor read through @nt/facts TA_CHAIN_GAS (chain-gas-file.test.ts pins that
//! side). It sits inside contracts/, so the public UNRLZD/contracts repo carries it too (at its root, one level up
//! from this crate either way). This computes this crate's own entry from its constants and asserts the file says
//! the same.
use near_sdk::serde_json::{self, json, Map, Value};
use trading_account::chain::exec::{
    BURN_CHAIN_MEASURED_CB, BURN_CHAIN_SETTLED_CB, GAS_CHAIN_MEASURED_CB, GAS_CHAIN_SETTLED_CB,
    GAS_CONT_UNWRAP,
};
use trading_account::chain::route::{
    BURN_ROUTE_LAYER_BASE, BURN_ROUTE_LAYER_PER_LEG, BURN_ROUTE_PER_LEG, BURN_ROUTE_PER_MID,
    BURN_ROUTE_REBASE, BURN_ROUTE_SETTLED, MAX_ROUTE_LEGS, ROUTE_EXEC_PER_LEG, ROUTE_EXEC_PER_MID,
};
use trading_account::chain::{
    CHAIN_OVERHEAD_TGAS, GAS_ACTION, GAS_CHAIN_CB, GAS_CHAIN_VIEW, GAS_FUND, MAX_CHAIN_GAS, MAX_TX_GAS_TGAS,
    TGAS,
};
use trading_account::platform::MIN_SYNC_GAS;
use trading_account::policy::GAS_OVERHEAD;
use trading_account::unwrap::{MEASURE_TGAS, SELL_UNWRAP_TGAS};
use trading_account::venues::kelytra::{GAS_CB_REGISTERED, GAS_REGISTER};
use trading_account::venues::tax::GATE_EXTRA_TGAS;
use trading_account::venues::GAS_VENUE_STORAGE;
use trading_account::{
    cb_gas, CB_MARGIN, GAS_CALLBACK, GAS_FEE_HOP, GAS_MT_TRANSFER, GAS_PER_ACTION, GAS_SHARDS_SOLD_CB,
    MIN_SWAP_GAS, WASM_MAX_BYTES,
};

fn file() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../ta-chain-gas.json");
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The file entry this crate's chain gas is.
fn entry_key() -> &'static str {
    match env!("CARGO_PKG_VERSION") {
        "1.7.0" => "1.7.0",
        v => panic!("no ta-chain-gas.json entry mapped for trading-account {v}"),
    }
}

/// Each key of `mine` equals the same key of `theirs`, and neither has a key the other lacks.
fn assert_same(path: &str, mine: &Map<String, Value>, theirs: &Map<String, Value>) {
    for (k, want) in mine {
        let got = theirs.get(k).unwrap_or_else(|| panic!("{path}.{k}: missing from the file"));
        match (want, got) {
            (Value::Object(w), Value::Object(g)) => assert_same(&format!("{path}.{k}"), w, g),
            _ => assert_eq!(got, want, "{path}.{k}: the file says {got}, the TA's constants give {want}"),
        }
    }
    for k in theirs.keys() {
        assert!(mine.contains_key(k), "{path}.{k}: in the file but not checked against the TA");
    }
}

/// A whole-TGas constant in TGas (a fraction would not survive the file's integers).
fn tgas(g: u64, name: &str) -> u64 {
    assert_eq!(g % TGAS, 0, "{name} is a whole number of TGas");
    g / TGAS
}

#[test]
fn chain_gas_matches_the_deploy_file() {
    let f = file();
    let key = entry_key();
    let mut theirs = f[key].as_object().unwrap_or_else(|| panic!("no entry {key}")).clone();
    assert!(theirs.remove("source").is_some_and(|s| s.is_string()), "the entry names its source");
    // rule B (CTO 25 Nov 03:10Z, Phase 3 resolved <= 500): the all-pages sync's attach is a measurement, not a TA
    // constant; the sandbox rows (contracts/tests v170_pages.rs worst_read_all_pages_attach: ceil(2 x the worst burn
    // + the fixed part) = 496 <= 500) pin it. Here: a whole TGas count the contract takes (sync_platform_config refuses
    // below MIN_SYNC_GAS) within the transaction's gas.
    let sync_all =
        theirs.remove("SYNC_ALL_PAGES_TGAS").and_then(|v| v.as_u64()).expect("SYNC_ALL_PAGES_TGAS");
    assert!(
        (MIN_SYNC_GAS..=MAX_TX_GAS_TGAS).contains(&sync_all),
        "SYNC_ALL_PAGES_TGAS {sync_all} outside MIN_SYNC_GAS..=MAX_TX_GAS_TGAS"
    );
    // C70-42 B5: the route section (chain/route.rs). Its constants equal the TA's; its rows, `fills` (a venue's leg
    // gas measured as a route leg) and `shapes` (a shape's need: the smallest attach that lands, one less refused
    // E_GAS), are measurements, not TA constants: contracts/tests v170_route_gas.rs and v170_route_revshare.rs read
    // each shape's need from this file and assert their search finds it. Here: each row names its sandbox row, and
    // every number is whole TGas within the transaction's gas.
    let mut route = theirs.remove("route").and_then(|v| v.as_object().cloned()).expect("the route section");
    for part in ["fills", "shapes"] {
        let rows =
            route.remove(part).and_then(|v| v.as_object().cloned()).unwrap_or_else(|| panic!("route.{part}"));
        assert!(!rows.is_empty(), "route.{part} is empty");
        for (name, row) in &rows {
            let row = row.as_object().unwrap_or_else(|| panic!("route.{part}.{name}"));
            assert!(
                row.get("row").is_some_and(|r| r.is_string()),
                "route.{part}.{name} names its sandbox row"
            );
            for (k, v) in row.iter().filter(|(k, _)| k.as_str() != "row") {
                let n = v.as_u64().unwrap_or_else(|| panic!("route.{part}.{name}.{k}: whole TGas"));
                assert!(n <= MAX_TX_GAS_TGAS, "route.{part}.{name}.{k} {n} past MAX_TX_GAS_TGAS");
            }
        }
    }
    let consts = json!({
        "MAX_ROUTE_LEGS": MAX_ROUTE_LEGS,
        "MIN_SWAP_GAS": MIN_SWAP_GAS,
        "BURN_ROUTE_LAYER_BASE": tgas(BURN_ROUTE_LAYER_BASE, "BURN_ROUTE_LAYER_BASE"),
        "BURN_ROUTE_LAYER_PER_LEG": tgas(BURN_ROUTE_LAYER_PER_LEG, "BURN_ROUTE_LAYER_PER_LEG"),
        "BURN_ROUTE_PER_MID": tgas(BURN_ROUTE_PER_MID, "BURN_ROUTE_PER_MID"),
        "BURN_ROUTE_SETTLED": tgas(BURN_ROUTE_SETTLED, "BURN_ROUTE_SETTLED"),
        "BURN_ROUTE_PER_LEG": tgas(BURN_ROUTE_PER_LEG, "BURN_ROUTE_PER_LEG"),
        "BURN_ROUTE_REBASE": tgas(BURN_ROUTE_REBASE, "BURN_ROUTE_REBASE"),
        "ROUTE_EXEC_PER_LEG": tgas(ROUTE_EXEC_PER_LEG, "ROUTE_EXEC_PER_LEG"),
        "ROUTE_EXEC_PER_MID": tgas(ROUTE_EXEC_PER_MID, "ROUTE_EXEC_PER_MID"),
    });
    assert_same(&format!("{key}.route"), consts.as_object().expect("an object"), &route);
    // 1.7: the lean Chain's two callbacks are each given loading at WASM_MAX_BYTES + their burn + CB_MARGIN
    // (cb_gas, rounded up to whole TGas); cb_gas's two loading terms are literals inside it, so cb_gas(0) must
    // equal the file's base + byte x WASM_MAX_BYTES exactly
    let base = theirs["callback_inputs"]["contract_loading_base_gas"].as_u64().expect("base gas");
    let byte = theirs["callback_inputs"]["contract_loading_byte_gas"].as_u64().expect("byte gas");
    assert_eq!(cb_gas(0), base + byte * WASM_MAX_BYTES, "cb_gas(0) = file base + file byte x WASM_MAX_BYTES");
    assert_eq!(cb_gas(7 * TGAS) - cb_gas(0), 7 * TGAS, "cb_gas adds its own term once");
    let callbacks = [GAS_CHAIN_MEASURED_CB.div_ceil(TGAS), GAS_CHAIN_SETTLED_CB.div_ceil(TGAS)];
    assert_eq!(
        CHAIN_OVERHEAD_TGAS,
        2 * GAS_CHAIN_VIEW + callbacks.iter().sum::<u64>() + 6 * GAS_ACTION,
        "the crate's overhead is no longer 2 views + 2 callbacks + 6 actions: update this test and the file"
    );
    // MAX_CHAIN_GAS: the transaction's gas less execute's overhead and the swap callback's budget
    assert_eq!(
        MAX_CHAIN_GAS,
        MAX_TX_GAS_TGAS - GAS_OVERHEAD / TGAS - GAS_CALLBACK - 2 * GAS_ACTION,
        "MAX_CHAIN_GAS = MAX_TX_GAS_TGAS - GAS_OVERHEAD - GAS_CALLBACK - 2 x GAS_ACTION"
    );
    let mine = json!({
        "GAS_CHAIN_VIEW": GAS_CHAIN_VIEW,
        "GAS_ACTION": GAS_ACTION,
        "callback_inputs": {
            "contract_loading_base_gas": base,
            "contract_loading_byte_gas": byte,
            "WASM_MAX_BYTES": WASM_MAX_BYTES,
            "CB_MARGIN": tgas(CB_MARGIN, "CB_MARGIN"),
            "BURN_CHAIN_MEASURED_CB": tgas(BURN_CHAIN_MEASURED_CB, "BURN_CHAIN_MEASURED_CB"),
            "BURN_CHAIN_SETTLED_CB": tgas(BURN_CHAIN_SETTLED_CB, "BURN_CHAIN_SETTLED_CB"),
        },
        "chain_callbacks_tgas": callbacks,
        "CHAIN_OVERHEAD_TGAS": CHAIN_OVERHEAD_TGAS,
        "GAS_FUND": GAS_FUND,
        "GAS_OVERHEAD": tgas(GAS_OVERHEAD, "GAS_OVERHEAD"),
        "GAS_CALLBACK": GAS_CALLBACK,
        "GAS_PER_ACTION": GAS_PER_ACTION,
        "MAX_TX_GAS_TGAS": MAX_TX_GAS_TGAS,
        "MAX_CHAIN_GAS": MAX_CHAIN_GAS,
        // X70-38: the sell fee hop and the tax gate, which every client attaches per version
        "GAS_FEE_HOP": GAS_FEE_HOP,
        "GATE_EXTRA_TGAS": GATE_EXTRA_TGAS,
        // X70-38: what a continuation's unwrapping pull adds (the executor's continuation gas)
        "GAS_CONT_UNWRAP": GAS_CONT_UNWRAP,
        // WP5b Q-E: the continuation callbacks' own budget (GAS_FUND's too) and a Kelytra setup trade's op gas, which
        // the trade core, the executor and the signer read per version: storage_deposit 10 + 2 x register_balance +
        // GAS_CB_REGISTERED beyond the GAS_CALLBACK `run` attaches (kelytra.rs plan)
        "GAS_CHAIN_CB": GAS_CHAIN_CB,
        "KELYTRA_SETUP_TGAS": GAS_VENUE_STORAGE + 2 * GAS_REGISTER + GAS_CB_REGISTERED - GAS_CALLBACK,
        // C70-35 (W39): what a wNEAR-paid sell's run adds, part of its need (unwrap.rs, the sell rule)
        "SELL_UNWRAP_TGAS": SELL_UNWRAP_TGAS,
        "SELL_MEASURE_TGAS": MEASURE_TGAS,
        // C70-42 B2: what a Shards sell's op budgets beyond the swap's callback (lib.rs: + GAS_SHARDS_SOLD_CB -
        // GAS_CALLBACK), per version since on_shards_sold's own term moved (1.6.0 165)
        "SHARDS_SOLD_EXTRA_TGAS": GAS_SHARDS_SOLD_CB - GAS_CALLBACK,
        // C70-41 C-1 (Rule 8): intents_convert verifier.mt_transfer gas
        "GAS_MT_TRANSFER": GAS_MT_TRANSFER,
    });
    assert_same(key, mine.as_object().expect("an object"), &theirs);
}
