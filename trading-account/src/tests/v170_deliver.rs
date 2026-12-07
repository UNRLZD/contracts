//! Delivers a receipt to one of this account's `#[private]` callbacks by name, with the JSON args
//! the receipt carries, as the runtime's entry point does (near-sdk's generated `Input`: fields by
//! name, absent `Option`s = None, unknown fields ignored). WP5 5e tests drive every callback chain
//! through it, with the args the code itself scheduled, or those args in their 1.6.0 shape.
use super::*;
use near_sdk::serde::de::DeserializeOwned;
use near_sdk::serde_json::{self, Value};

fn arg<T: DeserializeOwned>(v: &Value, k: &str) -> T {
    serde_json::from_value(v.get(k).cloned().unwrap_or(Value::Null))
        .unwrap_or_else(|e| panic!("{k}: {e} in {v}"))
}

pub(super) fn raw_or_json(args: &[u8]) -> Value {
    serde_json::from_slice(args).unwrap_or_else(|_| {
        use near_sdk::base64::Engine;
        let b64 = near_sdk::base64::engine::general_purpose::STANDARD.encode(args);
        serde_json::json!({ "_borsh": b64 })
    })
}

pub(super) fn raw_borsh<T: near_sdk::borsh::BorshDeserialize>(v: &Value) -> Option<T> {
    use near_sdk::base64::Engine;
    let s = v.get("_borsh")?.as_str()?;
    let bytes = near_sdk::base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    near_sdk::borsh::from_slice(&bytes).ok()
}

pub(super) fn dcl_n_checks(v: &Value) -> u64 {
    v["n_checks"]
        .as_u64()
        .or_else(|| raw_borsh::<(u64, DclGate)>(v).map(|x| x.0))
        .unwrap_or_else(|| panic!("no n_checks in {v}"))
}

/// The venue and settle callbacks of the I7 list (tests/fixtures/private_callbacks_v1_6_0.txt).
pub(super) const VENUE_CALLBACKS: [&str; 22] = [
    "on_chain_start",
    "on_chain_leg1",
    "on_chain_mid",
    "on_chain_settled",
    "on_chain_funded",
    "on_route_funded",
    "on_cont_refund_check",
    "on_cont_pulled",
    "on_cont_swapped",
    "on_swap_settled",
    "on_shards_sold",
    "on_shards_settled",
    "on_nearrr_tax",
    "on_nearrr_before",
    "on_nearrr_settled",
    "on_kelytra_registered",
    "on_kelytra_deposited",
    "on_kelytra_swapped",
    "on_kelytra_done",
    "on_curve_settled",
    "on_tax_gate_chain",
    "on_tax_gate",
];

pub(super) fn deliver(c: &mut TradingAccount, method: &str, v: &Value) {
    match method {
        "on_swap_settled" => c.on_swap_settled(
            arg(v, "client_order_id"),
            arg(v, "amount"),
            arg(v, "counted"),
            arg(v, "fee"),
            arg(v, "day_start"),
            arg(v, "order_id"),
            arg(v, "relayer_week"),
            arg(v, "relayer_counted"),
            arg(v, "proof"),
            arg(v, "relayer_gas"),
            arg(v, "native_trade"),
            arg(v, "no_reduce"),
            arg(v, "wrapped"),
            arg(v, "wrap_separate"),
            None,
            arg(v, "fire_gas"),
            arg(v, "mark"),
            None,
        ),
        "on_shards_sold" => c.on_shards_sold(arg(v, "token"), arg(v, "settle")),
        "on_shards_settled" => {
            c.on_shards_settled(arg(v, "settle"), arg(v, "credit"), arg(v, "liquid_before"))
        }
        "on_curve_settled" => c.on_curve_settled(
            arg(v, "settle"),
            arg(v, "liquid_before"),
            arg(v, "mode"),
            arg(v, "cap"),
            arg(v, "gas_allowance"),
        ),
        // v1.7 (C70-35): a RevShare sell's measured credit (not a 1.6.0 name)
        "on_wnear_credited" => {
            if let Some((s, used, charged, bc, before)) = raw_borsh::<(SettleArgs, U128, U128, U128, U128)>(v)
            {
                c.on_wnear_credited(s, used, charged, bc, before);
            } else {
                c.on_wnear_credited(
                    arg(v, "settle"),
                    arg(v, "used"),
                    arg(v, "charged"),
                    arg(v, "bc"),
                    arg(v, "before"),
                );
            }
        }
        "on_chain_start" => c.on_chain_start(arg(v, "st")),
        // v1.7 (WP3): the lean Chain's one measuring callback (not a 1.6.0 name)
        "on_chain_measured" => c.on_chain_measured(arg(v, "st")),
        "on_chain_leg1" => c.on_chain_leg1(arg(v, "st")),
        "on_chain_mid" => c.on_chain_mid(arg(v, "st")),
        "on_chain_settled" => c.on_chain_settled(arg(v, "st")),
        "on_chain_funded" => c.on_chain_funded(arg(v, "st"), arg(v, "quote")),
        "on_route_funded" => c.on_route_funded(arg(v, "rid"), arg(v, "settle")),
        "on_cont_refund_check" => {
            c.on_cont_refund_check(arg(v, "rid"), arg(v, "pull"), arg(v, "fc"), arg(v, "uw"), arg(v, "mark"))
        }
        "on_cont_unwrapped" => {
            if let Some((rid, amount, fee, mark)) = raw_borsh::<(String, U128, U128, Option<U64>)>(v) {
                c.on_cont_unwrapped(rid, amount, fee, mark);
            } else {
                c.on_cont_unwrapped(arg(v, "rid"), arg(v, "amount"), arg(v, "fee"), arg(v, "mark"));
            }
        }
        "on_cont_pulled" => c.on_cont_pulled(
            arg(v, "rid"),
            arg(v, "pull"),
            arg(v, "swap"),
            arg(v, "venue"),
            arg(v, "fc"),
            arg(v, "uw"),
            arg(v, "mark"),
        ),
        "on_cont_swapped" => {
            c.on_cont_swapped(arg(v, "rid"), arg(v, "amount"), arg(v, "leg"), arg(v, "venue"), arg(v, "mark"))
        }
        "on_nearrr_tax" => c.on_nearrr_tax(
            arg(v, "settle"),
            arg(v, "min_out"),
            arg(v, "dex"),
            arg(v, "label"),
            arg(v, "factory"),
        ),
        "on_nearrr_before" => c.on_nearrr_before(
            arg(v, "settle"),
            arg(v, "token"),
            arg(v, "pad_min"),
            arg(v, "dex"),
            arg(v, "factory"),
            None,
        ),
        "on_nearrr_settled" => c.on_nearrr_settled(arg(v, "settle"), arg(v, "before"), arg(v, "token"), None),
        "on_kelytra_registered" => c.on_kelytra_registered(arg(v, "settle"), arg(v, "k")),
        "on_kelytra_deposited" => c.on_kelytra_deposited(arg(v, "settle"), arg(v, "k")),
        "on_kelytra_swapped" => c.on_kelytra_swapped(arg(v, "settle"), arg(v, "k"), arg(v, "deposited")),
        "on_kelytra_done" => c.on_kelytra_done(
            arg(v, "settle"),
            arg(v, "k"),
            arg(v, "token"),
            arg(v, "amount"),
            arg(v, "used"),
            arg(v, "refund"),
        ),
        "on_tax_gate" => c.on_tax_gate(arg(v, "settle"), arg(v, "gate"), arg(v, "call")),
        "on_tax_gate_chain" => c.on_tax_gate_chain(
            arg(v, "settle"),
            arg(v, "gate"),
            arg(v, "chain"),
            arg(v, "rid"),
            arg(v, "venues"),
            None,
        ),
        // v1.7 (WP6)
        "on_refund_unwrapped" => {
            if let Some((id, amount, mark)) = raw_borsh::<(String, U128, Option<U64>)>(v) {
                c.on_refund_unwrapped(id, amount, mark);
            } else {
                c.on_refund_unwrapped(arg(v, "client_order_id"), arg(v, "amount"), arg(v, "mark"));
            }
        }
        "on_unwrap_pending" => c.on_unwrap_pending(),
        "on_venue_storage" => {
            if let Some((venue, amount, day_start, mark)) =
                raw_borsh::<(AccountId, U128, U64, Option<U64>)>(v)
            {
                c.on_venue_storage(venue, amount, day_start, mark);
            } else {
                c.on_venue_storage(arg(v, "venue"), arg(v, "amount"), arg(v, "day_start"), arg(v, "mark"));
            }
        }
        "on_dcl_storage_checked" => {
            let (n_checks, gate) = raw_borsh::<(u64, DclGate)>(v)
                .unwrap_or_else(|| panic!("expected borsh on_dcl_storage_checked in {v}"));
            c.on_dcl_storage_checked(n_checks, gate);
        }
        "on_cont_dcl_checked" => {
            if let Some((rid, amount, leg, venue, mark)) =
                raw_borsh::<(String, U128, chain::ChainLeg, Option<venues::Frozen>, Option<U64>)>(v)
            {
                c.on_cont_dcl_checked(rid, amount, leg, venue, mark);
            } else {
                c.on_cont_dcl_checked(
                    arg(v, "rid"),
                    arg(v, "amount"),
                    arg(v, "leg"),
                    arg(v, "venue"),
                    arg(v, "mark"),
                );
            }
        }
        m => panic!("deliver: no callback {m}"),
    }
}
