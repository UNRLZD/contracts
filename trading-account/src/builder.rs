//! v1.7 (C70-40, partner-api.md P4): the builder fee on top. A partner (the "builder", any NEAR account) may add
//! its own fee to a trade it sends, charged on the same base as our fee and sent to it at the same settle.
//!
//! - Units and names are the SDK's (build/m0-m2 packages/trade/src/builder.ts, partner-api.md §7b; owner
//!   2026-10-18, docs/OWNER.md:1480): `builder: {b, f}` on `execute` / `place_order`, `b` the builder's account,
//!   `f` its fee in tenths of a basis point (10 = 1 bp, 1,000 = 1%). Read from the raw JSON arguments, as
//!   `place_order` reads `via` and `max_out`, so `Op` (deny_unknown_fields) and every Rust signature stay as
//!   they are.
//! - The owner approves a builder once, through one door with two entries: `owner_approve_builder{builder,
//!   max_fee}` (its wallet, 1 yocto) and the signed op `approve_builder` (same body). `max_fee` 0 revokes. A
//!   device can never approve or raise one: there is no `Op` for it.
//! - Bounds are settings (inventory §8 A5; owner "don't hard coded it", OWNER.md:1442-1444): `builder_max_fee`
//!   (default and compiled ceiling 1,000 = the owner's 1%, OWNER.md:1446-1447) and `max_builders` (default 10).
//! - A trade charges `min(f, the approval now, builder_max_fee now)`; 0 charges nothing and the trade still
//!   runs. An order stores its `{b, f}` (side record `ob`, the `Order` layout is fixed) and each fire charges the
//!   lower of the stored `f` and the approval at that fire.
//! - 1Click routes (an `IntentsSwap`, a Chain whose leg 2 funds 1Click) refuse a builder (`E_BUILDER_ROUTE`):
//!   their fee is escrowed in the fixed-layout `Route` record and paid by up to five later receipts.
use crate::platform::model::{LIMITS, L_BUILDER_MAX_FEE, L_MAX_BUILDERS};
use crate::policy::{check_reserve, mul_div};
use crate::*;

/// `f` is in tenths of a basis point: a fee is `base x f / 100,000`.
pub const FEE_DENOM: u128 = 100_000;
/// The compiled ceiling of `f` and of an approval: 1% (the owner's, OWNER.md:1446-1447).
pub const MAX_BUILDER_FEE: u32 = 1_000;
const _: () = assert!(LIMITS[L_BUILDER_MAX_FEE].ceiling == MAX_BUILDER_FEE as u128);
/// The settle callbacks' extra TGas for the builder's transfer (measured: tests/tests/v170_builder.rs
/// `builder_settle_gas`), on top of each settle callback's own budget, only when the settle pays a builder.
pub const GAS_BUILDER: u64 = 1;

pub const E_BUILDER: &str = "E_BUILDER";
pub const E_BUILDER_FEE: &str = "E_BUILDER_FEE";
pub const E_BUILDERS_FULL: &str = "E_BUILDERS_FULL";
pub const E_BUILDER_ROUTE: &str = "E_BUILDER_ROUTE";

pub(crate) const K_BUILDERS: &[u8] = b"bd";
/// An order's builder record, its only one (card queue-contract, gas-fit: 1.7.0's `obi` id list cost an order
/// fill's settle a read of every builder order's id and a builder fill's settle its rewrite, 1.207 TGas of the
/// builder fill's 1.245 at 1,024 orders; removed before 1.7.0 shipped, so no account holds one).
const K_ORDER_BUILDER: &[u8] = b"ob";
const APPROVALS_V1: u8 = 1;

/// `builder` on a trade or an order: the builder's account and its fee in tenths of a basis point.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Builder {
    pub b: AccountId,
    pub f: u32,
}

/// What a settle charges a builder: `fee` = the most it may charge (`f` of the reserved base, as our `fee`).
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettleBuilder {
    pub b: AccountId,
    pub f: u32,
    pub fee: U128,
}

/// The owner's approvals (`bd`), a versioned record.
#[near(serializers = [borsh])]
#[derive(Default)]
struct Approvals {
    v: u8,
    list: Vec<(AccountId, u32)>,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuilderApproval {
    pub builder: AccountId,
    pub max_fee: u32,
}

/// floor(base x f / 100,000).
pub fn fee_of(base: u128, f: u32) -> u128 {
    mul_div(base, u128::from(f), FEE_DENOM)
}

/// A settle's charge for the builder by the same rule as our fee's: `rule(f, reserved)` is that rule applied to the
/// builder's `f` and its reserved maximum (0 without a builder). As ours, it is above the reserve only where ours
/// is (a Shards sell's fee on its actual output, paid from that output and counted as spend).
pub fn charge<F: Fn(u32, u128) -> u128>(b: Option<&SettleBuilder>, rule: F) -> u128 {
    b.map_or(0, |b| rule(b.f, b.fee.0))
}

/// The optional `builder` of `execute` / `place_order` (absent, null or `f` 0: none). A malformed one is
/// `E_BUILDER`, an `f` past the compiled 1% `E_BUILDER_FEE`, the account itself `E_BUILDER`.
fn check_builder(b: Builder) -> Option<Builder> {
    if b.f > MAX_BUILDER_FEE {
        fail(E_BUILDER_FEE);
    }
    if b.b == env::current_account_id() {
        fail(E_BUILDER);
    }
    (b.f > 0).then_some(b)
}

pub fn parse_builder(slice: &[u8]) -> Option<Builder> {
    if slice == b"null" {
        return None;
    }
    check_builder(serde_json::from_slice(slice).unwrap_or_else(|_| fail(E_BUILDER)))
}

pub fn from_input() -> Option<Builder> {
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct A {
        #[serde(default)]
        builder: Option<Builder>,
    }
    let input = env::input().filter(|i| !i.is_empty())?;
    let b = serde_json::from_slice::<A>(&input).unwrap_or_else(|_| fail(E_BUILDER)).builder?;
    check_builder(b)
}

fn approvals() -> Approvals {
    env::storage_read(K_BUILDERS)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or(Approvals { v: APPROVALS_V1, list: vec![] })
}

/// The owner's approval of `b` (0: none).
pub fn approval(b: &AccountId) -> u32 {
    approvals().list.iter().find(|(x, _)| x == b).map_or(0, |(_, f)| *f)
}

/// What a trade with `req` charges now: the lower of `f`, the approval and the live `builder_max_fee`; None at 0.
pub fn effective(req: &Builder, limit: u128) -> Option<Builder> {
    let f = req.f.min(approval(&req.b));
    let f = u32::try_from(u128::from(f).min(limit)).unwrap_or(0);
    (f > 0).then(|| Builder { b: req.b.clone(), f })
}

fn side_key(id: u64) -> [u8; 10] {
    let mut k = [0u8; 10];
    k[0..2].copy_from_slice(K_ORDER_BUILDER);
    k[2..].copy_from_slice(&id.to_le_bytes());
    k
}

pub fn save_order_bytes(id: u64, bytes: &[u8]) {
    env::storage_write(&side_key(id), bytes);
}

pub fn save_order(id: u64, b: &Builder) {
    save_order_bytes(id, &near_sdk::borsh::to_vec(b).unwrap_or_else(|_| fail("E_STATE")));
}

pub fn load_order(id: u64) -> Option<Builder> {
    env::storage_read(&side_key(id))
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
}

/// Drops the builder records of `gone` (one storage remove each, a no-op for an order without one).
pub fn remove_orders(gone: &[u64]) {
    for id in gone {
        env::storage_remove(&side_key(*id));
    }
}

impl TradingAccount {
    /// The approval door's body (`owner_approve_builder`, the signed `approve_builder`, factory 1.4.0's
    /// `create_account` through `init`). `max_fee` 0 revokes (never refused). A raise above the live
    /// `builder_max_fee`: `E_BUILDER_FEE`; a new builder past `max_builders`: `E_BUILDERS_FULL`; the account
    /// itself: `E_BUILDER`.
    /// Event `builder_approved{builder, max_fee, old_max_fee}`. Returns true when it stored a new builder (the
    /// owner's doors then check RESERVE; `init`'s storage is the creation deposit's, the protocol's rule).
    pub(crate) fn approve_builder(&mut self, builder: AccountId, max_fee: u32) -> bool {
        if builder == env::current_account_id() {
            fail(E_BUILDER);
        }
        let mut a = approvals();
        let at = a.list.iter().position(|(x, _)| x == &builder);
        let old = at.map_or(0, |i| a.list[i].1);
        if max_fee == 0 {
            if let Some(i) = at {
                a.list.remove(i);
            }
        } else {
            // a lowering is never refused (the charge is the lower of it and the live limit anyway)
            let limit = self.route_limit(L_BUILDER_MAX_FEE).min(u128::from(MAX_BUILDER_FEE));
            if u128::from(max_fee) > limit && max_fee > old {
                fail(E_BUILDER_FEE);
            }
            match at {
                Some(i) => a.list[i].1 = max_fee,
                None => {
                    if a.list.len() as u128 >= self.route_limit(L_MAX_BUILDERS) {
                        fail(E_BUILDERS_FULL);
                    }
                    a.list.push((builder.clone(), max_fee));
                }
            }
        }
        if a.list.is_empty() {
            env::storage_remove(K_BUILDERS);
        } else {
            a.v = APPROVALS_V1;
            env::storage_write(K_BUILDERS, &near_sdk::borsh::to_vec(&a).unwrap_or_else(|_| fail("E_STATE")));
        }
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"builder_approved\",\"data\":{{\"builder\":\"{builder}\",\"max_fee\":{max_fee},\"old_max_fee\":{old}}}}}"
        ));
        // a new approval's storage is the account's (a revoke or a change never grows it, so never refused)
        at.is_none() && max_fee > 0
    }

    /// The owner's doors (`owner_approve_builder`, the signed `approve_builder`): the approval, and RESERVE kept
    /// after a new one's storage.
    pub(crate) fn approve_builder_door(&mut self, builder: AccountId, max_fee: u32) {
        crate::close::assert_not_closing();
        if self.approve_builder(builder, max_fee) {
            // v1.7 (C70-42 B5b): escrowed route fees are never free NEAR here either (`free_liquid`)
            ok(check_reserve(crate::free_liquid(), 0));
        }
    }
}

/// `init`'s optional `approve_builder: {builder, max_fee}` (factory 1.4.0's `create_account`), read from the raw
/// arguments as `platform` / `follow` (an older factory passes none). Malformed: `E_INIT_ARGS`.
pub fn init_from_input() -> Option<BuilderApproval> {
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct A {
        #[serde(default)]
        approve_builder: Option<BuilderApproval>,
    }
    let input = env::input().filter(|i| !i.is_empty())?;
    serde_json::from_slice::<A>(&input).unwrap_or_else(|_| fail("E_INIT_ARGS")).approve_builder
}

crate::near_json! {
    /// v1.7 (C70-40): approves `builder` to charge up to `max_fee` tenths of a basis point on this account's trades
    /// (0 revokes). The owner's wallet, 1 yocto.
    #[payable]
    pub fn owner_approve_builder(&mut self, builder: AccountId, max_fee: u32) {
        self.assert_owner();
        self.approve_builder_door(builder, max_fee);
        crate::platform::controls::carry_from_input();
    }

    /// v1.7 (C70-40): the most `builder` can charge on a trade now, in tenths of a basis point (the SDK's
    /// `maxBuilderFee`): the lower of the approval and the live `builder_max_fee`; 0 when not approved.
    pub fn max_builder_fee(&self, builder: AccountId) -> u32 {
        let limit = self.route_limit(L_BUILDER_MAX_FEE);
        u32::try_from(u128::from(approval(&builder)).min(limit)).unwrap_or(0)
    }
}

#[near]
impl TradingAccount {
    /// v1.7 (C70-40): every approval, in the order made.
    pub fn get_builders(&self) -> Vec<BuilderApproval> {
        approvals().list.into_iter().map(|(builder, max_fee)| BuilderApproval { builder, max_fee }).collect()
    }
}
