//! Trading account (spec: docs/contract-spec.md v1.4.3 + docs/intents-spec.md §3 for v1.4). Runs as a NEP-591 global contract.
//! Security-critical: every rule below has a test (unit tests here, sandbox tests in
//! contracts/tests).
use near_sdk::json_types::{Base58CryptoHash, U128, U64};
use near_sdk::serde::{Deserialize, Serialize};
use near_sdk::{
    env, near, require, serde_json, AccountId, Allowance, Gas, GasWeight, NearToken, PanicOnDefault, Promise,
    PromiseError, PublicKey,
};

pub mod automation;
pub mod builder;
pub mod chain;
pub mod close;
pub mod fires;
pub mod intents;
pub mod json;
pub mod msg;
pub mod owner;
pub mod platform;
pub mod policy;
pub mod stake;
#[cfg(test)]
mod tests;
pub mod unwrap;
pub mod update;
pub mod upgrade;
pub mod venue_storage;
pub mod venues;

use intents::{Dest, OneClickConfig};
use msg::{Ctx, DexKind, Swap};

pub(crate) use policy::*;

#[macro_export]
macro_rules! near_json {
    () => {};
    (@m [$($m:meta),*] [$($n:meta),*]) => {};
    (@m [$($m:meta),*] [$($n:meta),*] #[private] $($rest:tt)*) => {
        $crate::near_json!(@m [$($m),*] [$($n,)* private] $($rest)*);
    };
    (@m [$($m:meta),*] [$($n:meta),*] #[payable] $($rest:tt)*) => {
        $crate::near_json!(@m [$($m),*] [$($n,)* payable] $($rest)*);
    };
    (@m [$($m:meta),*] [$($n:meta),*] #[init] $($rest:tt)*) => {
        $crate::near_json!(@m [$($m),*] [$($n,)* init] $($rest)*);
    };
    (
        @m [$($m:meta),*] [$($n:meta),*] #[lazy_state]
        $vis:vis fn $name:ident (&mut $slf:ident $(, $arg:ident : $ty:ty)* $(,)?) $body:block
        $($rest:tt)*
    ) => {
        #[cfg(not(test))]
        const _: () = {
            #[allow(unused_imports)]
            use $crate::{TradingAccount, TradingAccountExt};
            trait LazyRun {
                fn run(&mut self $(, $arg: $ty)*) -> bool;
            }
            impl LazyRun for TradingAccount {
                #[inline(always)]
                fn run(&mut $slf $(, $arg: $ty)*) -> bool $body
            }
            #[::near_sdk::near]
            impl TradingAccount {
                $(#[$m])*
                $(#[$n])*
                $vis fn $name() {
                    let mut _i = $crate::json::Input::read();
                    $(let $arg: $ty = _i.get(stringify!($arg));)*
                    _i.finish();
                    let mut _s: Self = ::near_sdk::env::state_read().unwrap_or_else(|| $crate::fail("E_NO_STATE"));
                    if <Self as LazyRun>::run(&mut _s $(, $arg)*) {
                        ::near_sdk::env::state_write(&_s);
                    }
                }
            }
        };
        #[cfg(test)]
        impl $crate::TradingAccount {
            $(#[$m])*
            #[allow(clippy::too_many_arguments)]
            $vis fn $name(&mut $slf $(, $arg: $ty)*) {
                let _ = (|| -> bool { $body })();
            }
        }
        $crate::near_json! { @m [] [] $($rest)* }
    };
    (@m [$($m:meta),*] [$($n:meta),*] #[$other:meta] $($rest:tt)*) => {
        $crate::near_json!(@m [$($m,)* $other] [$($n),*] $($rest)*);
    };
    (
        @m [$($m:meta),*] [$($n:meta),*]
        $vis:vis fn $name:ident ($($arg:ident : $ty:ty),* $(,)?) $(-> $ret:ty)? $body:block
        $($rest:tt)*
    ) => {
        #[cfg(not(test))]
        const _: () = {
            #[allow(unused_imports)]
            use $crate::{TradingAccount, TradingAccountExt};
            #[::near_sdk::near]
            impl TradingAccount {
                $(#[$m])*
                $(#[$n])*
                $vis fn $name() $(-> $ret)? {
                    let mut _i = $crate::json::Input::read();
                    $(let $arg: $ty = _i.get(stringify!($arg));)*
                    _i.finish();
                    $body
                }
            }
        };
        #[cfg(test)]
        impl $crate::TradingAccount {
            $(#[$m])*
            #[allow(clippy::too_many_arguments)]
            $vis fn $name($($arg: $ty),*) $(-> $ret)? $body
        }
        $crate::near_json! { @m [] [] $($rest)* }
    };
    (
        @m [$($m:meta),*] [$($n:meta),*]
        $vis:vis fn $name:ident (&mut $slf:ident $(, $arg:ident : $ty:ty)* $(,)?) $(-> $ret:ty)? $body:block
        $($rest:tt)*
    ) => {
        #[cfg(not(test))]
        const _: () = {
            #[allow(unused_imports)]
            use $crate::{TradingAccount, TradingAccountExt};
            #[::near_sdk::near]
            impl TradingAccount {
                $(#[$m])*
                $(#[$n])*
                $vis fn $name(&mut $slf) $(-> $ret)? {
                    let mut _i = $crate::json::Input::read();
                    $(let $arg: $ty = _i.get(stringify!($arg));)*
                    _i.finish();
                    $body
                }
            }
        };
        #[cfg(test)]
        impl $crate::TradingAccount {
            $(#[$m])*
            #[allow(clippy::too_many_arguments)]
            $vis fn $name(&mut $slf $(, $arg: $ty)*) $(-> $ret)? $body
        }
        $crate::near_json! { @m [] [] $($rest)* }
    };
    (
        @m [$($m:meta),*] [$($n:meta),*]
        $vis:vis fn $name:ident (&$slf:ident $(, $arg:ident : $ty:ty)* $(,)?) $(-> $ret:ty)? $body:block
        $($rest:tt)*
    ) => {
        #[cfg(not(test))]
        const _: () = {
            #[allow(unused_imports)]
            use $crate::{TradingAccount, TradingAccountExt};
            #[::near_sdk::near]
            impl TradingAccount {
                $(#[$m])*
                $(#[$n])*
                $vis fn $name(&$slf) $(-> $ret)? {
                    let mut _i = $crate::json::Input::read();
                    $(let $arg: $ty = _i.get(stringify!($arg));)*
                    _i.finish();
                    $body
                }
            }
        };
        #[cfg(test)]
        impl $crate::TradingAccount {
            $(#[$m])*
            #[allow(clippy::too_many_arguments)]
            $vis fn $name(&$slf $(, $arg: $ty)*) $(-> $ret)? $body
        }
        $crate::near_json! { @m [] [] $($rest)* }
    };
    ($($tt:tt)+) => {
        $crate::near_json!(@m [] [] $($tt)+);
    };
}

impl_json_arg!(
    Op,
    Vec<Op>,
    KeyKind,
    FeeConfig,
    Caps,
    Dex,
    Vec<Dex>,
    AutomationInit,
    FeeHop,
    SettleArgs,
    owner_auth::OwnerAuthInit,
    owner_auth::MultiPayload,
    owner_auth::PublicKey,
    builder::SettleBuilder,
    fires::CoSig,
    platform::controls::OverrideState,
    upgrade::RescueAsset,
    chain::exec::ChainSt,
    chain::exec::QuoteRec,
    chain::exec::IntentsPull,
    chain::exec::FireCharge,
    chain::ChainLeg,
    chain::Chain,
    venues::Frozen,
    Vec<venues::Frozen>,
    venues::kelytra::KelArgs,
    venues::tax::Gate,
    venues::tax::GatedCall,
);

/// v1.4 adds withdraw_cross_chain + remove_withdraw_destination (keys added before v1.4 lack
/// them: the owner re-adds the device key with owner_add_key after upgrading).
pub const DEVICE_METHODS: &str = "execute,withdraw_to_owner,lower_caps,place_order,cancel_order,revoke_automation,withdraw_cross_chain,remove_withdraw_destination,withdraw_from_intents,execute_order";
/// v1.3: the automation (24/7 orders) key may call ONLY this.
pub const AUTOMATION_METHODS: &str = "execute_order";
#[cfg(not(feature = "upgrade-test"))]
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(feature = "upgrade-test")]
pub const VERSION: &str = "upgrade-test";

pub(crate) const GAS_NEAR_DEPOSIT: u64 = 3; // TGas
pub(crate) const GAS_NEAR_WITHDRAW: u64 = 10;
pub(crate) const GAS_STORAGE_DEPOSIT: u64 = 10;
const GAS_REGISTER_ASSETS: u64 = 5;
pub(crate) const GAS_DCL_WITHDRAW: u64 = 60; // DEX schedules ft_transfer + its own callback
/// Plach withdraw: ft_transfer + after_withdraw callback inside Plach.
pub(crate) const GAS_PLACH_WITHDRAW: u64 = 30;
/// Reserved for `on_swap_settled` inside the E_GAS budget. Card queue-contract, gas-fit: the smallest whole TGas
/// that keeps 30% of the budget unburnt (own burn + loading at WASM_MAX_BYTES + the transfers' execution fees) at
/// the ceiling state (1,024 orders, 256 seen ids, 64 builder approvals): the plain relayer buy fill used 9.673 TGas
/// (9.673 / 0.7 = 13.8), the builder fill 10.201 of GAS_CALLBACK + builder::GAS_BUILDER (14.6 -> 15).
/// WP5b (CTO 25 Nov 13:38Z, one rule for every fixed budget: the max-input worst at most half the budget): 14 -> 22 -> 23
/// (Round 6: 2x the plain relayer buy fill's 11.046 TGas at 2.0 MB loading with 1,024 orders, 1,023 of them pending);
/// tests/tests/v170_wp5b_rows.rs `wp5b_cb_on_swap_settled_at_max_inputs` asserts the equality.
pub const GAS_CALLBACK: u64 = 23;
/// v1.1: per scheduled function-call action, the runtime pre-charges send + exec action
/// fees (~4.64 TGas + per-byte) from the caller's prepaid gas; budgeted in E_GAS.
pub const GAS_PER_ACTION: u64 = 5;
/// wrap.near storage_balance_bounds().min; paid once from the account balance in `init`.
pub const WRAP_STORAGE: u128 = 1_250_000_000_000_000_000_000;
const MAX_PLACH_ASSETS: usize = 4;
// v1.3 orders
pub const MAX_OPEN_ORDERS: usize = 64;
pub const MAX_TRIGGER_META: usize = 256;
/// v1.7 (C70-28, NL-10): an order's (and a continuation's) explicit venue list; was 3.
pub const MAX_ORDER_DEXES: usize = 8;
/// v1.7 (C70-29): the most orders one `get_orders` page returns, and its default page: the default
/// `max_open_orders`, so a default account's no-argument read is still its whole list. Measured on the worst-case
/// order (a Chain order with legs, max_out and rate, 1,024 B trigger; tests/tests/v170_config.rs
/// `c70_29_order_walks_at_1024`): about 0.42 TGas an order, 107.7 TGas and 354 kB a page of 256 (512: 212 TGas;
/// 768 and 1,024 exceed the 300 TGas a view gets).
pub const ORDERS_PAGE_MAX: usize = 256;
/// The automation key's gas allowance bounds what a compromised key can burn in gas.
pub const MIN_AUTOMATION_ALLOWANCE: u128 = 500_000_000_000_000_000_000_000; // 0.5 NEAR
/// v1.7 (WP6s, C70-87): the most keys one `owner_switch_keys` / `SwitchKeys` op names, adds and removes together.
/// The plan's floor (8 adds + 8 devices x 3 keys), kept: the sandbox row (contracts/tests/tests/v170_switch.rs
/// `wp6s_sandbox_gas_at_the_bound`) on both doors, on the worst path (every add listed, so failed and replaced),
/// holds the whole path at 82.8 TGas burnt and 108.9 reserved, under half the call's 300 (41 TGas to spare); no
/// cited need to raise it. It is never lowered (plan (1): per-key callbacks did not fit 32,
/// so a switch has one callback per call, `on_keys_switched`, and one for its replaces, `on_keys_replaced`).
pub const MAX_SWITCH_KEYS: usize = 32;
pub(crate) const K_ORDER_INDEX: &[u8] = b"oi";
/// v1.2.1: daily gas tally (start_ns, yocto) kept outside STATE (layout unchanged).
pub(crate) const K_DAY_GAS: &[u8] = b"gd";
/// v1.2.1: attached gas is charged to the daily cap at this conservative price: 2x NEAR's
/// minimum gas price (1e8 yocto/gas, the price both networks run at in all our measurements;
/// the protocol can raise it by <=1%/block only under sustained congestion).
pub const GAS_PRICE_BOUND: u128 = 200_000_000;
/// v1.2.1: max gas a swap op may attach, per DEX kind (router uses 150 Rhea / 100 DCL /
/// 280->clamped 265 Plach). Bounds what a call to an arbitrary token contract can burn.
pub const MAX_SWAP_GAS_RHEA: u64 = 200;
pub const MAX_SWAP_GAS_DCL: u64 = 150;
pub const MAX_SWAP_GAS_PLACH: u64 = 265;
/// A1-F1: a swap op must declare at least this much gas (it gets exactly its declared gas).
pub const MIN_SWAP_GAS: u64 = 20;
/// v1.5 (Shards): max gas of the wrap `ft_transfer_call` of a ShardsBuy (UI: 100 TGas) and of a
/// token's `sell_exact_in` (ShardsSell).
pub const MAX_SWAP_GAS_SHARDS_BUY: u64 = 150;
pub const MAX_SWAP_GAS_SHARDS_SELL: u64 = 100;
/// v1.5: attached to `withdraw_quote` (near_withdraw on wrap + native Transfer + its resolves).
pub const GAS_SHARDS_WITHDRAW: u64 = 150;
/// v1.5: static gas of `on_shards_sold`: itself + withdraw_quote + on_shards_settled + 2 action fees.
/// v1.7 B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table: its own term 5 -> 12, from 5.693 TGas net of its two calls' send fees
/// (tests/tests/shards.rs w25_shards_sell).
pub const GAS_SHARDS_SOLD_CB: u64 = 12 + GAS_SHARDS_WITHDRAW + GAS_CALLBACK + 2 * GAS_PER_ACTION;
/// v1.6.1 (sell fee from the proceeds): the `wrap.ft_balance_of(self)` view of a fee hop.
const GAS_FEE_VIEW: u64 = 5;
/// v1.6.1: static gas of `on_sell_fee`: itself + near_withdraw (or the late look's view) +
/// on_sell_fee_final + 2 action fees. v1.7 B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table: its own term 5 -> 12, from
/// 5.748 TGas net of its two calls' send fees (tests/tests/v161_fee.rs, the wNEAR payout's hop).
const GAS_SELL_FEE_CB: u64 = 12 + GAS_NEAR_WITHDRAW + GAS_CALLBACK + 2 * GAS_PER_ACTION;
const _: () = assert!(GAS_FEE_VIEW <= GAS_NEAR_WITHDRAW, "the late look fits on_sell_fee's budget");
/// v1.6.1: what a sell's settle callback gets on top of its own budget when it may have to collect
/// the fee from the proceeds (`fee_hop`): the view + `on_sell_fee` + 2 action fees.
pub const GAS_FEE_HOP: u64 = GAS_FEE_VIEW + GAS_SELL_FEE_CB + 2 * GAS_PER_ACTION;
/// v1.5: `max_total_fee_bps` sent with every Shards trade: the highest tax a Shards pool allows
/// (10%) + the in-token AMM LP fee (1%). The trade's real bound is its `min_out`.
pub const SHARDS_MAX_TOTAL_FEE_BPS: u16 = 1_100;
pub(crate) const K_ORDER_NEXT: &[u8] = b"on";
pub(crate) const K_AUTOMATION: &[u8] = b"ak";
/// v1.7 (plan §5.12, WP10): the gas-key records, keyed by role. Written only by 1.7.0+ code;
/// `migrate` drops it on a hop from <= 1.6.0 (a round trip through 1.6.0 may have replaced the
/// key it describes).
pub(crate) const K_GAS_KEYS: &[u8] = b"ag";
/// The state version from which `ag` exists: below it, `migrate` drops `ag`.
const GAS_KEYS_SINCE: u32 = 170;
/// v1.7 (WP10, no-limit sweep §6.9): the largest TA wasm this code ships as, build.sh's TA gate (the
/// 1.7.0 target, docs/contracts/ta-170-size-feasibility.md §7). A fixed callback budget pays
/// contract loading at this size: 35,445,963 gas + 1,089,295 gas per byte on every call (protocol
/// 86 `contract_loading_base` / `_bytes`, docs/contracts/ta-170-no-limit-sweep.md §0.1).
pub const WASM_MAX_BYTES: u64 = 2_000_000;
/// A fixed callback budget in gas: loading at `WASM_MAX_BYTES` + `own` (its measured burn + margin).
pub const fn cb_gas(own: u64) -> u64 {
    35_445_963 + 1_089_295 * WASM_MAX_BYTES + own
}
/// The margin over a callback's measured burn (its state can grow past the measured case).
pub const CB_MARGIN: u64 = 2 * TGAS;
/// v1.7 (WP10): `on_automation_set`'s own burn (loading excluded), measured in the sandbox
/// (tests/tests/v170_gas_key.rs asserts it stays below), and its budget. C70-25 n2: 5 TGas (was 3), measured 4.05
/// at 1,024 orders and 256 seen ids (tests/tests/v170_config.rs c70_29_order_walks_at_1024). (B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table):
/// 5 -> 9 from 6.228 TGas at 2.0 MB.
const BURN_AUTOMATION_CB: u64 = 9 * TGAS;
const GAS_AUTOMATION_CB: u64 = cb_gas(BURN_AUTOMATION_CB + CB_MARGIN);
const MAX_ASSET_ID_LEN: usize = 128;

#[near(serializers = [borsh, json])]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Caps {
    pub max_trade_yocto: U128,
    pub daily_cap_yocto: U128,
}

#[near(serializers = [borsh, json])]
#[derive(Clone, Debug)]
pub struct FeeConfig {
    pub fee_bps: u16,
    pub fee_recipient: AccountId,
}

#[near(serializers = [borsh, json])]
#[derive(Clone, Debug)]
pub struct Dex {
    pub id: AccountId,
    pub kind: DexKind,
}

#[derive(Deserialize, Clone, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub enum Op {
    NearDeposit {
        amount: U128,
    },
    NearWithdraw {
        amount: U128,
    },
    StorageDeposit {
        token: AccountId,
        amount: U128,
    },
    FtTransferCall {
        token: AccountId,
        receiver_id: AccountId,
        amount: U128,
        msg: String,
        gas: U64,
    },
    /// Plach `register_assets{asset_ids}` for self (1 yocto). v1.1.
    PlachRegisterAssets {
        dex: AccountId,
        asset_ids: Vec<String>,
    },
    /// Plach buy with native NEAR: `deposit_near{operations: <msg>}` with deposit = amount,
    /// where `msg` is the router's `{"operations":[...],"referrer":..}` object. v1.1.
    PlachDepositNear {
        dex: AccountId,
        amount: U128,
        msg: String,
        gas: U64,
    },
    /// Plach `withdraw{asset_id, amount}` of the account's own inner balance, always to
    /// self (`withdraw_to` never sent). `amount: None` = Full. Rescues stuck swap output.
    /// Not spend. v1.1.
    PlachWithdraw {
        dex: AccountId,
        asset_id: String,
        amount: Option<U128>,
    },
    /// v1.2: register self on a DCL-kind DEX (for accounts created before v1.2): one atomic
    /// batch `storage_deposit{registration_only}` (DCL_REGISTRATION) + `storage_withdraw{}`
    /// -> 0.1 NEAR stays locked (asset storage), 0.4 (order/LP slots) comes straight back.
    /// v1.7 (DCL240-1, C70-01): refused `E_BAD_OP` (DCL 2.4.x has no storage_withdraw); the
    /// variant stays so a stored or signed op of that kind decodes and is refused.
    DexStorageDeposit {
        dex: AccountId,
    },
    /// v1.2: recover the account's OWN undelivered swap output from an allowlisted DEX,
    /// always to self (the DEX pays the caller; no destination parameter). Not spend.
    /// RheaClassic -> `claim_lostfound{token_id}` (1 yocto; full claim, amount must be null);
    /// RheaDcl -> `withdraw_asset{token_id, amount?}` (no deposit). Plach: PlachWithdraw.
    DexWithdraw {
        dex: AccountId,
        token: AccountId,
        amount: Option<U128>,
    },
    /// v1.5: buy a Shards token (curve or in-token AMM) with `amount` wNEAR:
    /// `wrap.ft_transfer_call{receiver_id: token, amount, msg}` where the contract builds msg
    /// `{"v":1,"action":"buy","order_id","min_amount_out":min_out,"max_total_fee_bps","deadline_ns"}`
    /// itself (no caller-supplied field, so no recipient: the token credits the sender = self).
    /// `token` = `<label>.<F>` for an allowlisted ShardsToken factory F. Spend = amount.
    ShardsBuy {
        token: AccountId,
        amount: U128,
        min_out: U128,
        gas: U64,
        /// v1.7 (A-04, plan §7.1 P2): the token that pays: absent (or wNEAR) = 1.6.0's wNEAR buy; another
        /// token = a buy paid in the coin's quote asset (`pay.ft_transfer_call`, built as a Chain's Shards
        /// leg 2), so a rebased Shards-Q leg 2 is a plain order. No NEAR leg, no fee (F-04).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pay: Option<AccountId>,
    },
    /// v1.5: sell `amount` of a Shards token for at least `min_out` wNEAR (net of tax and LP fee):
    /// `token.sell_exact_in` (panics = reverted on any refusal), then `on_shards_sold` asks the
    /// token to pay the exact credit out with `withdraw_quote{amount}` (never a `recipient_id`, so
    /// it pays the caller = self, in native NEAR). Fee on what was credited AND arrived.
    ShardsSell {
        token: AccountId,
        amount: U128,
        min_out: U128,
        gas: U64,
    },
    /// v1.5: pay out the account's own quote credit stuck in a Shards token (a sell whose payout
    /// failed): `token.withdraw_quote{}`, which pays the caller = self. Not spend.
    ShardsWithdrawQuote {
        token: AccountId,
    },
    /// v1.6: buy on a launchpad curve venue (venues/*.rs builds every call; no caller msg,
    /// method or recipient). Last op (one swap).
    CurveBuy(venues::CurveTrade),
    /// v1.6: sell on a launchpad curve venue. Last op (one swap).
    CurveSell(venues::CurveTrade),
    /// v1.6: venue housekeeping that pays this account (claims, withdraws of own balances,
    /// Kelytra register/deposit). Not a swap.
    CurveClaim(venues::CurveClaim),
    /// v1.6 (routing C.1): two on-chain legs, one signature; leg 2's input = min(Q delta
    /// measured inside the route, max_mid). Last op (one swap).
    Chain(Box<chain::Chain>),
    /// v1.6 (routing C.2): NEAR -> Q through a signed 1Click quote into this account's intents
    /// balance; a continuation (`execute_order` on a cont id) pulls and swaps. Device only.
    IntentsSwap(chain::IntentsSwap),
    /// v1.6: continuation step only (`execute_order` on a cont id); refused in `execute`.
    IntentsPull(chain::exec::IntentsPull),
    /// v1.6 (F-01): device veto of the pending auto-upgrade (restrict-only; no swap).
    CancelAutoUpgrade {},
    /// v1.7 (plan §3.3, WP5 5c): veto pending platform-config items by identity (`items`, the
    /// names `get_platform_state` lists) or every pending one (`all`). Restrict-only.
    VetoConfig {
        items: Option<Vec<String>>,
        all: Option<bool>,
    },
    /// v1.7 (plan §3.2, §3.8): follow the platform's widening config. The device may only turn
    /// it off (`on: false`); on is owner-only.
    SetFollow {
        on: bool,
    },
    /// v1.7 (plan §3.2, §7.1 F5): switch a venue off for this account (`off: true`), or set the
    /// device's own switch-off back to `Platform` (`off: false`; never an owner's or the
    /// platform's switch-off).
    DisableVenue {
        id: AccountId,
        off: bool,
    },
    /// v1.7 (WP10, plan §5.12, O-09): rotate the automation key, from a key that is or was
    /// platform-listed to an approved, unrefused NEW key: `gas_key` (NEP-611, no allowance) or a
    /// plain key with `allowance` (<= `max_automation_allowance`, charged to the day's spend);
    /// `mode` `next` (default: promoted by its first fire) or `retire_now`. Alone in an execute.
    RotateAutomation {
        public_key: PublicKey,
        gas_key: bool,
        allowance: U128,
        #[serde(default)]
        mode: Option<automation::AutomationMode>,
    },
    /// v1.7 (WP10): lifts the device's own pause of the automation slot. Alone in an execute.
    ResumeAutomation {},
    /// v1.7 (C70-81, plan D10): pause the automation slot (current, `next`, an install in flight):
    /// the keys kept, every fire refused until a resume (`ResumeAutomation` lifts the device's own).
    /// A restrict-only control: charged, never refused (as 1.7.0's `revoke_automation` was; that
    /// name keeps 1.6.0's meaning, the slot vacated and its keys deleted).
    PauseAutomation {},
    /// v1.7 (WP6, P-01; venue_storage.rs): top up this account's own storage at `venue` (an
    /// exact-id entry whose `storage_top_up_op` > 0: Plach) without `registration_only`. Device
    /// only; counted as spend; each <= the entry's `storage_top_up_op` (no daily window: P7 removed).
    VenueStorageDeposit {
        venue: AccountId,
        amount: U128,
    },
    /// v1.7 (WP6, O-01; update.rs): edit an order in place (device only; every op of such an
    /// execute is one). Refused while pending, and `E_ORDER_CHANGED` when `amount_in` is not the
    /// stored one. The order's revision goes +1 (C70-28).
    UpdateOrder(update::OrderUpdate),
    /// v1.7 (C70-42, docs/contracts/ta-170-route-op.md): a layered graph of typed legs, one signature (§1.1). The one
    /// swap and the last op. Checked by `chain::route::check_route`; its dispatch is a later slice, so `run` refuses it
    /// (`E_ROUTE_NOT_BUILT`) and it sends nothing.
    Route(Box<chain::route::RouteOp>),
    /// v1.7 (C70-41 C-1, docs/money-flows/intents-convert.md): convert a token in this account's NEAR Intents balance
    /// into native NEAR under a signed 1Click quote (`verifier.mt_transfer` detached, 1 yocto). Standalone in device `execute`.
    IntentsConvert {
        token_id: String,
        amount: U128,
        signed_quote: String,
        signature: String,
    },
}

impl Op {
    /// v1.7 (WP5 5d): ops a dispatch checks against the effective config (a venue that sends new
    /// funds, a fee). Recovery and housekeeping ops never read it, so a config record this code
    /// can't read (`E_STATE`) never blocks them (plan §3.4, V9).
    fn needs_config(&self) -> bool {
        match self {
            Op::FtTransferCall { .. }
            | Op::PlachDepositNear { .. }
            | Op::ShardsBuy { .. }
            | Op::ShardsSell { .. }
            | Op::CurveBuy(_)
            | Op::CurveSell(_)
            | Op::Chain(_)
            | Op::Route(_)
            | Op::IntentsSwap(_)
            | Op::DexStorageDeposit { .. }
            | Op::VenueStorageDeposit { .. } => true,
            Op::CurveClaim(cl) => matches!(
                cl.action,
                venues::ClaimAction::KelytraDeposit
                    | venues::ClaimAction::MemeCookingRegister
                    | venues::ClaimAction::KelytraRegister
            ),
            _ => false,
        }
    }

    /// v1.7 (WP5 5e): ops that name a venue or register storage on one (they read the venue rows).
    fn names_venue(&self) -> bool {
        !matches!(
            self,
            Op::NearDeposit { .. }
                | Op::NearWithdraw { .. }
                | Op::IntentsPull(_)
                | Op::CancelAutoUpgrade {}
                | Op::VetoConfig { .. }
                | Op::SetFollow { .. }
                | Op::DisableVenue { .. }
                | Op::RotateAutomation { .. }
                | Op::ResumeAutomation {}
                | Op::PauseAutomation {}
                | Op::UpdateOrder(_)
                | Op::IntentsConvert { .. }
        )
    }

    /// v1.7 (A-02): ops that list a new intents route (an IntentsSwap; a Chain whose leg 2 funds a
    /// 1Click quote): their execute sweeps first, then checks `max_listed_routes`.
    fn lists_route(&self) -> bool {
        match self {
            Op::IntentsSwap(_) => true,
            Op::Chain(c) => matches!(c.leg2, chain::ChainLeg::IntentsFund { .. }),
            _ => false,
        }
    }

    /// v1.7 (WP10): the automation-slot ops; each stands alone in an execute.
    fn is_automation(&self) -> bool {
        matches!(self, Op::RotateAutomation { .. } | Op::ResumeAutomation {})
    }

    /// v1.7 (plan §3.2 device row): the restrict-only controls. An execute holding only these
    /// runs on the R2-03 path; mixed with any other op it is refused. v1.7 (C70-81): the pause too.
    fn is_control(&self) -> bool {
        matches!(
            self,
            Op::CancelAutoUpgrade {}
                | Op::VetoConfig { .. }
                | Op::SetFollow { .. }
                | Op::DisableVenue { .. }
                | Op::PauseAutomation {}
        )
    }
}

#[derive(Deserialize, Clone, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub enum KeyKind {
    FunctionCall,
    // v1.7 (queue-contract Q9, docs/money-flows/automation-gas.md R1): the compiled-out `GasKey` kind (feature
    // `gas-keys`, an AddKey funded from the account by TransferToGasKey) is deleted: the account never funds a gas key.
}

/// v1.3 limit/TP/SL order. Stored under its own key (not in STATE), so the v1.2 state layout
/// is unchanged and `migrate` stays a no-op.
#[near(serializers = [borsh])]
#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct Order {
    pub token_in: AccountId,
    pub token_out: AccountId,
    pub amount_in: U128,
    pub min_out: U128,
    /// Opaque to the contract (UI/executor trigger description).
    pub trigger_meta: String,
    pub expires_at_ns: U64,
    pub dexes: Vec<AccountId>,
    pub pending: bool,
}

#[derive(Serialize, Clone, Debug)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct OrderView {
    pub id: U64,
    #[serde(flatten)]
    pub order: Order,
    /// v1.6: a Chain order's stored legs (absent for a plain order)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<chain::OrderVia>,
    /// v1.7 (C70-42): a Route order's stored graph class (absent for plain/Chain orders)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<chain::route::RouteClassIn>,
    /// v1.7 (A-04): a rebased Chain order's record (read from chain, never the engine)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebased: Option<chain::Rebased>,
    /// v1.7 (O-04): a Chain order's floor on leg 2's own input
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<chain::ChainRate>,
    /// v1.7 (C70-28): the revision a fire of this order names (`execute_order`'s `revision`)
    pub revision: U64,
    /// v1.7 (C70-40): the builder placed with the order (each fire charges at most the approval then)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builder: Option<builder::Builder>,
}

/// The view reads as its order (`get_order(..).pending`).
impl std::ops::Deref for OrderView {
    type Target = Order;
    fn deref(&self) -> &Order {
        &self.order
    }
}

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct TradingAccount {
    owner: AccountId,
    wrap: AccountId,
    dex_allowlist: Vec<Dex>,
    fee: FeeConfig,
    caps: Caps,
    day: Day,
    seen_orders: SeenOrders,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct Config {
    pub owner: AccountId,
    pub wrap: AccountId,
    pub dex_allowlist: Vec<Dex>,
    pub fee_bps: u16,
    pub fee_recipient: AccountId,
    pub caps: Caps,
    pub version: String,
}

fn fail(code: &str) -> ! {
    env::panic_str(code)
}

fn ok<T>(r: Result<T, &'static str>) -> T {
    r.unwrap_or_else(|e| fail(e))
}

crate::near_json! {
    #[init]
    pub fn init(
        owner: AccountId,
        fee_config: FeeConfig,
        caps: Caps,
        dex_allowlist: Vec<Dex>,
        wrap: AccountId,
        automation: Option<AutomationInit>,
        owner_auth: Option<owner_auth::OwnerAuthInit>,
        code_hash: Option<Base58CryptoHash>,
    ) -> Self {
        require!(fee_config.fee_bps <= MAX_FEE_BPS, "E_FEE");
        // v1.6: owner kind + salt (factory 1.3.0 passes `owner_auth` for a verified signed
        // creation; absent = the id rule, docs/owner-v16-spec.md §3)
        owner::write_initial_owner_auth(&owner, owner_auth);
        // v1.6 (F-03): state version
        upgrade::write_state_version();
        // v1.6 (R2-11): the code the factory created this account with (factory 1.3.0 passes its
        // effective hash), so auto-upgrade never schedules the code the account already runs
        if let Some(h) = code_hash {
            let c: near_sdk::CryptoHash = h.into();
            env::storage_write(upgrade::K_CODE_HASH, &c);
        }
        let mut s = Self {
            owner,
            wrap: wrap.clone(),
            dex_allowlist,
            fee: fee_config,
            caps,
            day: Day { start_ns: utc_day_start(env::block_timestamp()), spent_yocto: 0 },
            seen_orders: SeenOrders::default(),
        };
        // v1.7 (WP8, plan §3.6): factory 1.4.0 creates the account under the published config and
        // the owner's `follow` (`platform`, `follow`: read from the raw arguments, so a 1.6.0-style
        // call keeps its arity; an older factory passes neither and nothing is stored, as 1.6.0)
        let (platform, follow) = platform::created::init_args();
        let init_slots = s.init_platform(platform, follow);
        // v1.7 (C70-40): factory 1.4.0 may carry the owner's one builder approval (`approve_builder`), checked as
        // the owner's door checks it, against the config just written
        if let Some(a) = builder::init_from_input() {
            s.approve_builder(a.builder, a.max_fee);
        }
        // v1.4.7: one-signature onboarding with 24/7 orders on. The factory passes the owner's
        // automation key here (never as a raw AddKey in its batch): the account installs it
        // through the same path as owner_set_automation_key, so it is in the relayer role set
        // before its AddKey lands, and code that doesn't know this argument installs nothing.
        if let Some(a) = automation {
            if a.public_key.curve_type() == near_sdk::CurveType::MLDSA65 {
                fail("E_BAD_KEYS");
            }
            // v1.7 (WP10, plan §5.12 A1): `lanes` (factory 1.4.0) installs a NEP-611 gas key, which
            // carries no allowance (step 0 fact 1)
            if a.lanes.is_some_and(|n| {
                n == 0 || n > platform::model::LIMITS[platform::model::L_GAS_KEY_NONCES].ceiling as u32
            }) {
                fail("E_LANES");
            }
            if a.lanes.is_none() && a.allowance.0 < MIN_AUTOMATION_ALLOWANCE {
                fail("E_ALLOWANCE");
            }
            // v1.4.8: None (or UNLIMITED) = no weekly allowance: nothing stored
            if let Some(w) = a.weekly_yocto.filter(|w| w.0 != UNLIMITED) {
                env::storage_write(K_RELAYER_ALLOWANCE, &w.0.to_le_bytes());
                // v1.7 (WP1, X-10 / RA7-6): the allowance init writes is logged, as every later set
                env::log_str(&format!(
                    "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"relayer_allowance_set\",\"data\":{{\"old_weekly_yocto\":null,\"new_weekly_yocto\":\"{}\"}}}}",
                    w.0
                ));
            }
            automation::install_init(a.public_key, a.allowance.0, a.lanes, &init_slots);
        }
        let me = env::current_account_id();
        // v1.1: register self on wNEAR so the first near_deposit is not skimmed for storage.
        // v1.7 (DCL240-1, C70-01): nothing registers on DCL any more (DCL 2.4.x removed
        // storage_withdraw, so 1.2's lean storage_deposit + storage_withdraw batch failed for every
        // new account; swaps need no DCL storage)
        let regs = vec![env::promise_create(
            wrap.clone(),
            "storage_deposit",
            format!("{{\"account_id\":\"{me}\",\"registration_only\":true}}").as_bytes(),
            NearToken::from_yoctonear(WRAP_STORAGE),
            Gas::from_tgas(GAS_STORAGE_DEPOSIT),
        )];
        let targets = vec![wrap.clone()];
        // v1.4.3 (SC-3): the outcome is reported (event + get_init_registration), not silent.
        let args = serde_json::to_vec(&InitRegArgs { targets }).unwrap_or_else(|_| fail("E_JSON"));
        let cb = env::promise_batch_then(env::promise_and(&regs), &me);
        env::promise_batch_action_function_call_weight(
            cb,
            "on_init_registered",
            &args,
            NearToken::from_yoctonear(0),
            Gas::from_gas(GAS_INIT_REG_CB),
            GasWeight(1),
        );
        s
    }

    /// v1.4.3 (SC-3): result of init's wNEAR / DCL registrations, in `targets` order. Emits
    /// `init_registration{results: [{target, ok}]}` and stores it for `get_init_registration`.
    /// A failed one leaves the account working but unregistered there: register again with a
    /// `StorageDeposit` (wrap) op. v1.7: wNEAR only (DCL240-1).
    #[private]
    pub fn on_init_registered(&mut self, targets: Vec<AccountId>) {
        let n = env::promise_results_count();
        let res: Vec<InitRegistration> = targets
            .into_iter()
            .enumerate()
            .map(|(i, target)| {
                let i = i as u64;
                let ok = i < n && !matches!(env::promise_result_checked(i, 0), Err(PromiseError::Failed));
                InitRegistration { target, ok }
            })
            .collect();
        let json = serde_json::to_string(&res).unwrap_or_else(|_| fail("E_JSON"));
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"init_registration\",\"data\":{{\"results\":{json}}}}}"
        ));
        env::storage_write(K_INIT_REG, &near_sdk::borsh::to_vec(&res).unwrap_or_else(|_| fail("E_STATE")));
    }
}

#[near]
impl TradingAccount {
    /// v1.4.3 (SC-3): what init's registrations did ([] = not reported yet, or an account created
    /// before v1.4.3). `ok: false` = not registered there by init; clients should re-register.
    pub fn get_init_registration(&self) -> Vec<InitRegistration> {
        env::storage_read(K_INIT_REG)
            .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
            .unwrap_or_default()
    }

    /// Called by `owner_upgrade` in the same receipt as `UseGlobalContract`. v1 state
    /// layout is unchanged, so this is a read-and-rewrite; later versions map old -> new.
    #[private]
    #[init(ignore_state)]
    pub fn migrate() -> Self {
        // v1.7 (plan §5.1 U4, §5.12): dispatch on the state version found at entry. Q-F (CTO 24 Nov,
        // ta-170-wp5b-layout.md §9): one above this code's is a later layout (a downgrade): refused before
        // anything is read or written, never read as this code's
        let sv_in = upgrade::stored_state_version();
        if sv_in.is_some_and(|v| v > upgrade::STATE_VERSION) {
            fail("E_STATE_VERSION");
        }
        let mut s: Self = env::state_read().unwrap_or_else(|| fail("E_NO_STATE"));
        if sv_in.is_none_or(|v| v < GAS_KEYS_SINCE) {
            env::storage_remove(K_GAS_KEYS);
            // v1.7 (WP10): older code may have replaced or deleted keys without them (G15)
            platform::roles::clear_flags();
        }
        // a same-version reinstall: nothing foreign ran, so nothing below needs re-arming
        let reinstall = sv_in == Some(upgrade::STATE_VERSION);
        // v1.4.3: materialize the relayer role set of <= v1.4.1 state and put a stored automation
        // key back in it (heals a v1.4.2 account left in the ROLESET-001 state).
        if let Some(k) = s.automation_key() {
            relayer_role_ensure(&k);
        }
        let now = env::block_timestamp();
        // v1.7 (WP4, T4 / T6 / D2.4; the time-rule decisions of 2026-10-08): nothing waits any more.
        // A cap raise older code left pending applies now when it is still bound to the caps in
        // force (RA5-1: its base, written with it); one whose base is gone or differs (older code
        // changed the caps after it, or 1.4.3/1.4.4 wrote no base) is dropped, as `lower_caps` /
        // `owner_set_caps` would have. A destination still pending becomes active now. The
        // re-arms of 1.4.5-1.6.0 (RA4-5, RA4-5b) are gone: there is no window left to protect.
        if !reinstall {
            // D1.13: an auto-upgrade older code scheduled under the 72 h rule is dropped
            upgrade::drop_pending_at_migrate();
            if let Some(p) = pending_caps() {
                let base = env::storage_read(K_PENDING_BASE)
                    .and_then(|b| near_sdk::borsh::from_slice::<(Caps, PendingCaps)>(&b).ok())
                    .filter(|(_, bound)| *bound == p)
                    .map(|(b, _)| b);
                if base.as_ref() == Some(&s.caps) {
                    caps_event("caps_raised", &p.caps);
                    s.caps = p.caps;
                    env::storage_remove(K_PENDING_CAPS);
                } else {
                    cancel_caps_raise("migrate");
                }
            }
            env::storage_remove(K_PENDING_BASE);
            // one event for all of them (plan §5.9: no new path logs once per item)
            let mut d = intents::dests();
            let mut ids = vec![];
            for (id, dest) in d.list.iter_mut().filter(|(_, x)| x.active_at_ns.0 > now) {
                dest.active_at_ns = U64(now);
                ids.push(id.to_string());
            }
            if !ids.is_empty() {
                intents::save_dests(&d);
                env::log_str(&format!(
                    "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"withdraw_destinations_active\",\"data\":{{\"dest_ids\":[{}],\"active_at_ns\":\"{now}\"}}}}",
                    ids.join(",")
                ));
            }
        }
        // v1.4.5 (RA4-3): an install marker whose key is the current key or no longer a member is
        // stale (its callback ran under older code): drop it, so owner_clear_relayer_key works.
        if let Some(k) =
            env::storage_read(K_INSTALLING).and_then(|b| near_sdk::borsh::from_slice::<PublicKey>(&b).ok())
        {
            // v1.7 (WP10 review n5): `ai` = `ak` is stale only from code before 1.7.0; 1.7.0's refill of the current
            // plain key marks exactly that while its batch is in flight
            let older = sv_in.is_none_or(|v| v < GAS_KEYS_SINCE);
            if (older && s.automation_key().as_ref() == Some(&k)) || !relayer_keys().contains(&k) {
                env::storage_remove(K_INSTALLING);
            }
        }
        // v1.7 (WP10): code before 1.7.0 left its retirements unflagged: flagged for deletion
        if sv_in.is_none_or(|v| v < GAS_KEYS_SINCE) {
            automation::seed_retired(s.automation_key());
        }
        // v1.6: owner kind + salt for accounts from before 1.6.0 (idempotent; §3 id rule, owner
        // signatures on only for `0x` owners)
        if !env::storage_has_key(owner::K_OWNER_AUTH) {
            owner::write_initial_owner_auth(&s.owner, None);
        }
        // v1.6 (F2, external audit): records that fail closed (E_STATE) from now on are brought to
        // this layout first: routes from builds before 9a0dd084 are rewritten; a Chain order whose
        // via predates V16-01 (no leg-1 bound, can never fire safely) is cancelled.
        // v1.7 (queue-contract 9 Nov): read only where the index is bounded (chain::MIGRATE_ROUTE_READS). Never keyed on
        // `sv`: 1.6.0's predecessor door removes it before the batch (1.6.0 lib.rs:2238)
        let (rewritten, route_in_flight) = chain::migrate_routes();
        if rewritten > 0 {
            env::log_str(&format!(
                "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"routes_migrated\",\"data\":{{\"count\":{rewritten}}}}}"
            ));
        }
        // v1.6 (F3, external audit): never install under in-flight work. The doors check before
        // the batch; this re-checks in the batch receipt itself (UseGlobalContract + migrate are one
        // receipt), so a trade that started in between reverts the whole upgrade (code included).
        // After migrate_routes (it reads the routes), BEFORE the via cleanup below (INDEP-4: a
        // pending fire of such an order still blocks the install).
        // v1.7 (A-02): the routes were read once above (a continuation in flight), the rest here. An index past
        // MIGRATE_ROUTE_READS holds no continuation in flight (chain::MIGRATE_ROUTE_READS: a 1.6.0 fire sweeps first),
        // so skipping it loses nothing
        // C70-29 (F2): older code (<= 1.6.0) kept no `op`: one walk builds it from
        // the stored orders (so an order its fire left pending, even one started after the door, refuses below)
        // and finds the vias that fail closed. A reinstall of this code reads the `op` it kept and walks nothing.
        let mut unreadable = vec![];
        if !reinstall {
            let mut pending = vec![];
            for (id, _) in order_index() {
                if load_order(id).is_some_and(|o| o.pending) {
                    pending.push(id);
                }
                if chain::via_unreadable(id) {
                    unreadable.push(id);
                }
            }
            pending.sort_unstable();
            set_pending_order_ids(&pending);
        }
        if route_in_flight || upgrade::in_flight() {
            fail("E_IN_FLIGHT");
        }
        for id in unreadable {
            remove_order(id);
            order_event("order_cancelled", id);
        }
        // UNR-D-01 (2A): migrating unallocated accounts self-fund fixed platform storage from their
        // own surplus above `owner_hold + RESERVE + 200*byte` (fallback: `request_allocation` if short).
        if !crate::close::is_closing() && !env::storage_has_key(platform::records::K_PX) {
            let byte = env::storage_byte_cost().as_yoctonear();
            let budget = liquid_balance()
                .saturating_sub(s.owner_hold())
                .saturating_sub(RESERVE)
                .saturating_sub(200 * byte);
            platform::self_allocate(s.fee.fee_bps, budget, &relayer_keys_or_empty());
        }
        // v1.6 (F-03): the state version this code leaves (later code dispatches on it)
        upgrade::write_state_version();
        s
    }
}

crate::near_json! {
    // ---------------- device methods (predecessor == self) ----------------

    pub fn execute(&mut self, ops: Vec<Op>, client_order_id: String, expires_at_ns: U64, max_in_yocto: U128) {
        // 1 (v1.3: and not the automation key)
        self.assert_device();
        // v1.6 (R2-03): a veto-only execute is a safety action like cancel_order / lower_caps:
        // charged, never refused by the daily cap. v1.7 (WP5 5c, checklist F14): every
        // restrict-only control (Op::is_control), alone or together, takes this path
        if !ops.is_empty() && ops.len() <= MAX_OPS && ops.iter().all(Op::is_control) {
            crate::close::assert_not_closing();
            self.charge_device_gas(true);
            for op in ops {
                self.device_control(op);
            }
            return;
        }
        crate::close::assert_not_closing_or_abort_locked();
        let now = env::block_timestamp();
        // F1: expired routes' escrow settles in `run` (W20: once the ops' gas is known, on the gas beyond it), and in
        // the two branches below at their end, on the gas left over
        // 2
        ok(check_expiry(now, expires_at_ns.0));
        // v1.7 (C70-41 C-1): standalone convert in device `execute`; check gas floor before any state write.
        if ops.iter().any(|o| matches!(o, Op::IntentsConvert { .. })) {
            if ops.len() != 1 {
                fail("E_BAD_OP");
            }
            ok(check_gas(1, (GAS_PER_ACTION + GAS_MT_TRANSFER) * TGAS, env::prepaid_gas().as_gas()));
            ok(self.seen_orders.insert(client_order_id.clone(), expires_at_ns.0, now));
            if let Some(Op::IntentsConvert { token_id, amount, signed_quote, signature }) =
                ops.into_iter().next()
            {
                self.intents_convert(token_id, amount, signed_quote, signature, &client_order_id, now);
            }
            return;
        }
        // 3
        ok(self.seen_orders.insert(client_order_id.clone(), expires_at_ns.0, now));
        // v1.7 (WP10, plan §5.12): an automation-slot op stands alone
        if ops.len() == 1 && ops[0].is_automation() {
            match ops.into_iter().next() {
                Some(Op::RotateAutomation { public_key, gas_key, allowance, mode }) => {
                    self.rotate(public_key, allowance.0, gas_key, None, mode, false, max_in_yocto.0)
                }
                Some(Op::ResumeAutomation {}) => self.resume(false),
                _ => {}
            }
            self.charge_device_gas(false);
            // F1 (W20): after the op's calls are scheduled, so only gas beyond them and GAS_OVERHEAD closes
            if chain::escrow_total() > 0 {
                self.sweep(GAS_OVERHEAD);
            }
            return;
        }
        // v1.7 (WP6, O-01): an execute of order edits only (one order each; nothing moves)
        if !ops.is_empty() && ops.len() <= MAX_OPS && ops.iter().all(|o| matches!(o, Op::UpdateOrder(_))) {
            self.charge_device_gas(false);
            for op in ops {
                if let Op::UpdateOrder(u) = op {
                    self.update_order(u, now);
                }
            }
            // v1.7 (C70-42 B5, CTO Ruling 4): escrowed route fees are not free for an edit's storage either
            ok(check_reserve(free_liquid(), 0));
            // F1 (W20): nothing scheduled; only gas beyond GAS_OVERHEAD closes
            if chain::escrow_total() > 0 {
                self.sweep(GAS_OVERHEAD);
            }
            return;
        }
        // v1.7 (C70-40): the optional `builder` of these arguments (only a trade reads it)
        let builder = builder::from_input();
        self.run(ops, &client_order_id, max_in_yocto.0, now, None, None, builder, 0);
    }

    /// v1.3: execute an open order (predecessor == self). Through the automation key (24/7
    /// relayer): SELL orders (token_out == wrap) and, since v1.4.7, BUY orders (token_in ==
    /// wrap); since v1.7 (C70-57) token -> token orders (wrap on neither side) too. v1.4.8: no weekly
    /// limit by default; with an owner-set weekly allowance (opt-in) sells charge max(min_out, floor)
    /// and buys their whole spend + gas (at least the floor = allowance / 20) per ISO week, and so do
    /// token -> token fires (v1.7, weekly-t2t: their output deposits + gas). Any order through a device
    /// key (tab runner). The ops must be exactly one swap of the
    /// order's token_in/amount_in on one of its DEXes into its token_out with parsed min_out
    /// >= the order's min_out, optionally preceded by NearDeposit (<= amount_in, buys),
    /// StorageDeposit and PlachRegisterAssets. Caps/fee/reserve/gas as `execute`. The order
    /// goes Pending; the settle callback removes it (filled) or reopens it (swap failed).
    /// v1.7 (WP1, plan §5.15 "What the co-signature binds"): `cosig` = the watchers' co-signature of
    /// this fire (`fires::CoSig`). A relayer fire needs one while the platform's co-signing switch is on
    /// (`cosign.relayer.on`, off by default, C70-26); any fire that carries one has it verified and bound
    /// to its op and the order's revision (fires::check).
    /// v1.7 (C70-28, C70-67): `revision` = the order's revision the fire was decided on (`get_order`).
    /// A stored order's fire (ids 1..2^62) without it (a 1.6-shaped call) or with another one is
    /// refused `E_ORDER_CHANGED` before the order goes pending and before any promise. Continuations
    /// (ids >= 2^63) keep their own nonce and ignore it; the nonce kill (u64::MAX) is refused first.
    pub fn execute_order(
        &mut self,
        order_id: U64,
        ops: Vec<Op>,
        cosig: Option<fires::CoSig>,
        revision: Option<U64>,
    ) {
        // v1.7 (WP1, CS18): the gateway's nonce kill (a relayer transaction at a high nonce that moves
        // nothing) is refused before anything else, on any key
        if order_id.0 == fires::NONCE_ADVANCE_ID {
            fail(fires::E_NONCE_ADVANCE);
        }
        self.assert_self();
        crate::close::assert_not_closing_or_abort_locked();
        // v1.7 (WP10, plan §5.12): a relayer key fires only as the current key or `next`, never
        // revoked or retired (E_AUTOMATION_RETIRED); `next`'s first fire promotes it
        let pk = env::signer_account_pk();
        if is_relayer(&pk) {
            self.fire_key(&pk);
        }
        // C1-M1: role by an explicit set (current + pending + retired automation keys).
        // v1.4.9 (UNR-A-08): assert_self requires signer == self, so this is the key that signed
        // the call, never the outer signer of a Delegate action.
        // v1.6 (routing C.2.4): continuation ids >= 2^63 (pull + one swap within stored terms)
        if order_id.0 >= chain::CONT_BASE {
            return self.fire_continuation(order_id.0, ops, cosig);
        }
        // v1.7 (plan §3.7, K2): ids 2^62..2^63 are a future copy-trade role's; no current role
        // fires one (an order a later version stored there, after a downgrade)
        if order_id.0 >= COPY_ORDER_BASE {
            fail("E_NO_ORDER");
        }
        let relayer = is_relayer(&env::signer_account_pk());
        let now = env::block_timestamp();
        let mut order = load_order(order_id.0).unwrap_or_else(|| fail("E_NO_ORDER"));
        // v1.7 (C70-28): the terms the fire was decided on are the stored ones
        let fires_revision = fires::revision(order_id.0);
        if revision.map(|r| r.0) != Some(fires_revision) {
            fail("E_ORDER_CHANGED");
        }
        // v1.6: an order with stored Chain legs fires only a Chain, a Route order only a Route, a plain order neither
        let chain_order = chain::load_via(order_id.0).is_some();
        let route_order = chain::load_order_route(order_id.0);
        ok(chain::check_order_kind(chain_order, route_order.is_some(), &ops));
        if order.pending {
            fail("E_ORDER_PENDING");
        }
        if now > order.expires_at_ns.0 {
            fail("E_EXPIRED");
        }
        // v1.7 (WP5 5d): a fire reads the effective config once, before the order goes Pending.
        // A platform-refused relayer key fires nothing (R3; contract-side only, the key is kept).
        // A fire is a new entry on its code path (plan §3.5 features): a Chain order's on
        // CHAIN_ORDERS, a Route order's on ROUTE_ORDERS, a relayer fire with a non-NEAR output
        // on RELAYER_BUYS
        let d = self.dispatch(now);
        if relayer && d.key_refused(&env::signer_account_pk()) {
            fail("E_KEY_REFUSED");
        }
        if chain_order {
            d.require(platform::model::F_CHAIN_ORDERS);
        }
        if route_order.is_some() {
            d.require(platform::model::F_ROUTE_ORDERS);
        }
        if relayer && order.token_out != self.wrap {
            d.require(platform::model::F_RELAYER_BUYS);
        }
        let mut relayer_week = None;
        let mut relayer_buy = false;
        // v1.7 (A-04): no rebased Chain order's (`rb`) fire takes a further weekly charge (the original
        // fire took it)
        let rebased = if relayer { chain::load_rebased(order_id.0) } else { None };
        let weekly = || relayer_allowance().filter(|_| rebased.is_none());
        // v1.4.7: the relayer also fires limit BUYS (token_in == wrap), exactly as stored. v1.7
        // (C70-57): and token -> token orders (wrap on neither side), exactly as stored under every
        // check below and in `run` (1.6.x refused them, E_RELAYER_SELL_ONLY). Such a fire trades no
        // NEAR, but NEAR still leaves the account: its required output deposits (C70-85) and its gas.
        // An owner-set allowance bounds every NEAR out, so it is charged to the week as a buy is
        // (`relayer_buy`, C70-57 follow-up weekly-t2t): spend + gas, at least the floor.
        // v1.4.8: the weekly allowance is opt-in. Without one (the default) there is no weekly
        // accounting, no floor and no fire count; every per-fire check below and in `run` still
        // applies. With one, a buy's or a token -> token fire's whole NEAR spend (+ gas) is charged
        // in `run`, once known.
        if relayer && order.token_out != self.wrap {
            if let Some(allowance) = weekly() {
                // early refusal (before the order goes Pending): at least the floor must fit, and a
                // buy's amount_in (a token -> token amount_in is no NEAR)
                let mut w = relayer_week_state();
                roll_week(&mut w, now);
                let floor = allowance / MAX_RELAYER_FIRES_PER_WEEK;
                let min_charge =
                    if order.token_in == self.wrap { order.amount_in.0.max(floor) } else { floor };
                if w.spent_yocto.checked_add(min_charge).is_none_or(|x| x > allowance) {
                    fail("E_RELAYER_WEEKLY");
                }
                relayer_buy = true;
            }
        } else if relayer {
            if let Some(allowance) = weekly() {
                let mut w = relayer_week_state();
                roll_week(&mut w, now);
                // C1-L3: a fire costs max(min_out, allowance / MAX_RELAYER_FIRES_PER_WEEK)
                let floor = allowance / MAX_RELAYER_FIRES_PER_WEEK;
                let charge = order.min_out.0.max(floor);
                let spent = w.spent_yocto.checked_add(charge);
                match spent {
                    Some(x) if x <= allowance => w.spent_yocto = x,
                    _ => fail("E_RELAYER_WEEKLY"),
                }
                save_relayer_week(&w);
                // v1.4.8 (RA7-1): a provably failed fire gives back only what exceeds the floor
                relayer_week = Some((w.start_ns, charge.saturating_sub(floor)));
            }
        }
        // v1.7 (WP1): what a co-signature binds, from the op as it stands (fires::bound_of), the
        // order's signed ladder, and the policy; checked once the fire is built (run's own refusals
        // come first)
        let policy = d.cosign_policy();
        let bound = cosig.as_ref().and_then(|_| {
            let me = env::current_account_id();
            let e = self.route_env(&me, now, d.fee_bps(), &d);
            fires::bound_of_ops(&e, &ops)
        });
        let ladder = cosig.as_ref().map(|_| fires::Ladder::of(&order.trigger_meta));
        order.pending = true;
        save_order(order_id.0, &order);
        let max_in = self.caps.max_trade_yocto.0;
        // v1.7 (C70-40): the builder stored with the order (each fire charges at most the approval then)
        let builder = builder::load_order(order_id.0);
        let base_rid = format!("order:{}", order_id.0);
        let rid = match route_order.as_ref() {
            Some(ro) => {
                let m = ro.v1().mids.iter().map(|l| l.len()).sum();
                if chain::check_route_ids(&base_rid, m, true).is_err() {
                    format!("{base_rid}#{}", fires::Rf::load(order_id.0).nonce)
                } else {
                    base_rid
                }
            }
            None => base_rid,
        };
        let nonce = self.run(
            ops,
            &rid,
            max_in,
            now,
            Some((order_id.0, order, relayer_week, relayer_buy)),
            Some(d),
            builder,
            fires::pq_cosig_gas(cosig.as_ref()),
        );
        ok(fires::check(
            cosig.as_ref(),
            &policy,
            relayer,
            order_id.0,
            fires_revision,
            nonce.unwrap_or_default(),
            bound.as_ref(),
            ladder.as_ref(),
        ));
    }
}

impl TradingAccount {
    /// Steps 4-8 of `execute` (spec), shared with `execute_order` (order = constraints).
    /// v1.7 (WP5 5d): `d` = the effective config the fire already read; a device execute reads it
    /// here when an op needs it (`Op::needs_config`).
    /// v1.7 (WP1): an order fire returns the co-signature nonce it carries (fires::on_order_fire).
    /// v1.7 (C70-40): `builder` = the trade's requested builder (`execute`'s argument, an order's stored one).
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        ops: Vec<Op>,
        client_order_id: &str,
        max_in: u128,
        now: u64,
        mut order: Option<OrderRun>,
        d: Option<platform::dispatch::Dispatch>,
        builder: Option<builder::Builder>,
        pq_cosig_extra: u64,
    ) -> Option<u64> {
        let me = env::current_account_id();
        // v1.7 (WP5 5d): a relayer fire checks the venues' `relayer` flag; every venue check reads
        // the one table `get_effective_venues` shows (requirement A)
        let relayer_fire = order.is_some() && is_relayer(&env::signer_account_pk());
        let d = d.or_else(|| ops.iter().any(Op::needs_config).then(|| self.dispatch(now)));
        let dsp = || d.as_ref().unwrap_or_else(|| fail("E_STATE"));
        // v1.7 (WP5 5e): the venue rows this execute plans against: the dispatch's table (base rows,
        // then the dispatchable overlay rows) when it read the config; else, for recovery and
        // housekeeping, the same table read tolerantly (an unreadable record leaves the base table,
        // so it never blocks them). WP5b (Q-H): recovery ops (withdraws, claims, storage targets) read
        // `recover`: an overlapped venue resolves to its older claimant there (`Lenient`), as at 2094835c2,
        // never `E_VENUE_OVERLAP` (swap paths only) nor no row, in either table
        let (tolerant, base_rows, lenient);
        let (allow, recover): (&dyn venues::Table, &dyn venues::Table) = match &d {
            Some(d) => {
                lenient = platform::dispatch::Lenient(d);
                (d, &lenient)
            }
            None if ops.iter().all(|o| !o.names_venue()) => (&venues::Rows::NONE, &venues::Rows::NONE),
            None => {
                tolerant = self.dispatch_tolerant();
                match &tolerant {
                    Some(t) => {
                        lenient = platform::dispatch::Lenient(t);
                        (t, &lenient)
                    }
                    None => {
                        base_rows = venues::Rows {
                            allow: std::borrow::Cow::Owned(self.dex_allowlist.clone()),
                            rules: std::borrow::Cow::Borrowed(&[]),
                        };
                        (&base_rows, &base_rows)
                    }
                }
            }
        };
        let use_fire = platform::dispatch::Use::fire(relayer_fire);
        // v1.7 (WP1, plan §5.12, §5.14 design 9-10): an order fire's record (`rf`): the emergency
        // levers (off by default), the day's count, the nonce it carries, its side deposits (MS6)
        let mut fire = order.as_ref().map(|(id, ..)| {
            let mut rf = fires::Rf::load(*id);
            let n = fires::on_order_fire(
                *id,
                &mut rf,
                relayer_fire,
                dsp().limit(platform::model::L_ORDER_FIRES_PER_DAY),
                dsp().limit(platform::model::L_MAX_UNPROVEN_REOPENS),
                now,
            );
            (*id, rf, n)
        });
        let side_limit = d.as_ref().map_or(0, |d| d.limit(platform::model::L_SIDE_DEPOSITS_PER_TARGET));
        // X-25: a relayer fire registers only on its order's own tokens (a Chain order's stored Q, a Route order's middles)
        let via_q =
            order.as_ref().filter(|_| relayer_fire).and_then(|(id, ..)| chain::load_via(*id)).map(|v| v.q);
        let ro_loaded = order.as_ref().and_then(|(id, ..)| chain::load_order_route(*id));
        let ro_mids: Vec<AccountId> =
            if relayer_fire { ro_loaded.as_ref().map_or_else(Vec::new, |r| r.mid_tokens()) } else { vec![] };
        // MS6: the side deposits a relayer fire drops (ops by index; a Chain leg's venue pre-calls by
        // receiver, frozen into the Chain's callbacks)
        let mut skip_ops: Vec<usize> = vec![];
        let skip_storage: Vec<AccountId> = vec![];
        // v1.7 (WP1, §5.14 design 10): the trade call sends native NEAR outside wrap.near (a relayer
        // reopen then counts toward `max_unproven_reopens`)
        let mut native_trade = false;
        // v1.7 (WP5 5d): every fee this dispatch reserves or plans is the effective fee (every op
        // with a fee reads the config; the rest never charge one)
        let fee_bps = d.as_ref().map_or(self.fee.fee_bps, |d| d.fee_bps());
        // 4: validate ops, compute spend + fee + native outflow
        let mut spend: u128 = 0;
        let mut native_out: u128 = 0;
        let mut gas: u64 = 0;
        // F1 (W20, CTO 25 Nov 13:38Z): a device execute sweeps when escrow is held or it lists a new route, as `execute`
        // did first; now at step 6, once the ops' gas is known
        let sweeps = order.is_none() && (chain::escrow_total() > 0 || ops.iter().any(Op::lists_route));
        // W20: the expired routes a new route's room needs closed (`listing_need`), the op's own closes at step 6
        let mut room: usize = 0;
        // The (single) swap op: (input amount, part of it counted as spend, max fee, the fee's base). v1.7
        // (C70-40): the base, so a builder's fee is reserved on the same amount as ours.
        let mut swap: Option<(u128, u128, u128, u128)> = None;
        // v1.4.3 (ORDER-001): how the swap's result proves a refund (see on_swap_settled).
        let mut proof = SwapProof::Token;
        // v1.5: the token of a ShardsSell (its settle chain starts with on_shards_sold)
        let mut shards_sell: Option<AccountId> = None;
        // v1.6: the planned curve trade (the swap op), built once here and dispatched below
        let mut curve: Option<venues::Plan> = None;
        // v1.7 (WP5 5e): the curve trade's overlay entry, which its callbacks name by id
        let mut curve_entry: Option<AccountId> = None;
        // v1.6 (taxed tokens): an order fire whose output token taxes transfers after the DEX's
        // min_out check is gated on the token's own tax view (venues/tax.rs)
        let mut tax_gate: Option<venues::tax::Gate> = None;
        let mut gated: Option<venues::tax::GatedCall> = None;
        // v1.6: a Chain / IntentsSwap op (dispatched with the settle args, step 7)
        let mut route: Option<(Op, Option<chain::exec::IntentsPlan>)> = None;
        // v1.7 (WP5 5e): a Chain's leg venues as its callbacks keep them (plan §3.3)
        let mut chain_venues: Vec<venues::Frozen> = vec![];
        // v1.6.1: the swap pays its NEAR output in wNEAR (a fee hop may unwrap the fee from it)
        let mut pays_wnear = false;
        // v1.7 (C70-42 slice B, B2): a route's token_out its execute must register (C70-85), and whether a layer 1 leg
        // spends wNEAR by ft_transfer_call (the route's U1: this execute's wrap is the settle's to unwrap, capped there)
        // v1.7 (C70-42 slice B, B3; C70-85): a route's token_out and every middle, registered in this execute
        let mut route_out: Vec<AccountId> = vec![];
        let mut route_lg: Vec<u64> = vec![];
        let mut route_rates: Vec<Option<chain::ChainRate>> = vec![];
        let mut route_rebases: u64 = 0;
        let mut route_extra_dexes: Vec<String> = vec![];
        let mut route_l0_dexes: Vec<String> = vec![];
        let mut route_total_gas: u64 = 0;
        let mut route_dcl_info: Option<(u64, u128)> = None;
        let mut route_wnear = false;
        // v1.7 (C70-42 slice B, B4): a route whose last layer has a leg paying token_out in wNEAR its venue forces (a
        // RevShare curve sell): measured and unwrapped at its settle, as such a sell alone is (C70-35)
        let mut route_measure = false;
        // B5 (CTO ruling 2): the bytes of every Held record a route can write (one per middle), kept liquid with
        // RESERVE at the door: routes (and 24/7 fires) can be in flight at once, and a callback's Held write must land
        let mut route_held: u64 = 0;
        // C70-85 / UNR-D-18: max non-skipped StorageDeposit per token, non-wrap DCL outputs needing view check,
        // deferred FtTransferCall swap when DCL output view check gates it.
        let mut reg_amounts: Vec<(AccountId, u128)> = vec![];
        let mut dcl_out: Vec<AccountId> = vec![];
        let mut dcl_ft: Option<venues::tax::GatedCall> = None;
        let mut dcl_ft_dex: Option<AccountId> = None;
        let mut dcl_chain: Option<(u64, u128, Vec<AccountId>)> = None;
        if ops.is_empty() {
            fail("E_BAD_OP");
        }
        // v1.7 (C70-40): a 1Click route escrows its fee in the fixed-layout Route record, paid by later
        // receipts (delivery, refund, expiry, continuation): no builder fee there, refused, never dropped
        if builder.is_some() && ops.iter().any(Op::lists_route) {
            fail(builder::E_BUILDER_ROUTE);
        }
        // v1.6.1 (R4): a device execute of unwraps only (wNEAR -> native NEAR) brings native NEAR
        // in; it sends 1 yocto per op and nothing else, so RESERVE does not refuse it (step 6)
        let unwrap_only = order.is_none() && ops.iter().all(|o| matches!(o, Op::NearWithdraw { .. }));
        let last = ops.len() - 1;
        let ord = order.as_ref().map(|(_, o, _, _)| o);
        let ord_wrap_in = ord.is_some_and(|o| o.token_in == self.wrap);
        let ord_token_out = ord.map(|o| o.token_out.clone());
        // v1.7 (C70-85): a Nira buy's output is a position the curve keeps (`venues::synthetic`): nothing is
        // ever sent to it, so there is nothing to register (the swap is the last op; a Chain's is its leg 2)
        let nira = |t: &venues::CurveTrade| {
            venues::resolve(allow, &t.venue) == Some(venues::Venue::Factory(venues::FactoryPad::Nira))
        };
        let dex_kind_of = |id: &AccountId| {
            allow
                .hits(id)
                .iter()
                .map(|h| &h.dex)
                .find(|d| &d.id == id && !venues::is_factory_entry(d.kind))
                .map(|d| d.kind)
                .or_else(|| venues::token_curve_kind(allow, id))
        };
        let out_held = match ops.last() {
            Some(Op::CurveBuy(t)) => nira(t),
            Some(Op::Chain(c)) => matches!(&c.leg2, chain::ChainLeg::CurveBuy(t) if nira(t)),
            Some(Op::Route(r)) => chain::route::legs_of(r)
                .iter()
                .any(|(_, l)| l.to == 0 && matches!(&l.leg, chain::ChainLeg::CurveBuy(t) if nira(t))),
            _ => false,
        };
        // v1.7 (C70-85): the output deposits a relayer fire must carry, known before its ops: its order's
        // token_out when not wNEAR, and a Chain's Q / Route's middles. MS6 never drops or counts the first deposit to each
        let fire_out: Vec<AccountId> = match (relayer_fire, ord) {
            (true, Some(o)) => [(o.token_out != self.wrap && !out_held).then(|| o.token_out.clone()), via_q.clone()]
                .into_iter()
                .flatten()
                .chain(ro_mids.iter().cloned())
                .collect(),
            _ => vec![],
        };
        let mut fire_out_sent: Vec<&AccountId> = Vec::new();
        // v1.7 (C70-85): a Chain's Q and its final output (check_chain's `token_out`)
        let mut chain_out: Option<(AccountId, String)> = None;
        let mut order_swaps = 0;
        let mut order_wrapped: u128 = 0;
        // v1.7 (WP6, W-01 U1): the NEAR this execute wraps (Σ NearDeposit)
        let mut wrapped_in: u128 = 0;
        // v1.7 (WP6, P-01): the venue storage top-ups (their reports attach after step 7)
        let mut top_ups: Vec<venue_storage::TopUp> = Vec::new();
        // v1.2.1: StorageDeposit may only target wrap, an allowlisted DEX, or this execute's
        // swap input/output token (checked after the loop, once the swap is parsed). v1.7 (WP5b): an
        // allowlisted DEX (an exact-id row) is looked up at the check, never listed.
        let mut storage_targets: Vec<AccountId> = vec![self.wrap.clone()];
        let mut storage_used: Vec<&AccountId> = Vec::new();
        for (i, op) in ops.iter().enumerate() {
            if let Some(o) = ord {
                ok(check_order_op(o, op, &self.wrap));
                // A1-F5: the TOTAL wrapped by one execute_order is <= amount_in
                if let Op::NearDeposit { amount } = op {
                    order_wrapped = ok(add(order_wrapped, amount.0));
                    if order_wrapped > o.amount_in.0 {
                        fail("E_ORDER_OPS");
                    }
                }
            }
            let is_swap = matches!(
                op,
                Op::FtTransferCall { .. }
                    | Op::PlachDepositNear { .. }
                    | Op::ShardsBuy { .. }
                    | Op::ShardsSell { .. }
                    | Op::CurveBuy(_)
                    | Op::CurveSell(_)
                    | Op::Chain(_)
                    | Op::IntentsSwap(_)
                    | Op::Route(_)
            );
            // v1.1: at most one swap and it is the last op, so it is the last action of its
            // receiver batch and the batch result is the swap result seen by the callback.
            if is_swap && i != last {
                fail("E_BAD_OP");
            }
            let (g, n) = match op {
                Op::NearDeposit { amount } => {
                    if amount.0 == 0 {
                        fail("E_BAD_OP");
                    }
                    if chain::busy(unwrap::K_MEASURE) {
                        fail(chain::E_Q_BUSY);
                    }
                    wrapped_in = ok(add(wrapped_in, amount.0));
                    (GAS_NEAR_DEPOSIT * TGAS, amount.0)
                }
                Op::NearWithdraw { .. } => (GAS_NEAR_WITHDRAW * TGAS, 1),
                Op::StorageDeposit { token, amount } => {
                    if amount.0 > MAX_STORAGE_DEPOSIT || token == &me {
                        fail("E_BAD_OP");
                    }
                    // v1.7 (WP1, X-25, review M9): a relayer fire registers only on the order's
                    // token_out, wNEAR on a buy and a Chain order's stored Q
                    if let (true, Some(o)) = (relayer_fire, ord) {
                        if token != &o.token_out
                            && !(token == &self.wrap && o.token_in == self.wrap)
                            && via_q.as_ref() != Some(token)
                            && !ro_mids.contains(token)
                        {
                            fail("E_STORAGE_TARGET");
                        }
                    }
                    // C70-85: a required output deposit (the first to its token) is not a side deposit
                    let required = fire_out.contains(token) && !fire_out_sent.contains(&token);
                    if required {
                        fire_out_sent.push(token);
                    }
                    if relayer_fire && !required && amount.0 == 0 {
                        fail("E_BAD_OP");
                    }
                    // MS6: past `side_deposits_per_target` to this target the deposit is dropped
                    // (`amount == 0` required deposits are exempt; positive deposits still count and drop cleanly)
                    if let (true, true, Some((id, rf, _))) =
                        (relayer_fire, !required || amount.0 > 0, fire.as_mut())
                    {
                        if !rf.take_side(token, side_limit) {
                            fires::side_skipped(*id, token);
                            skip_ops.push(i);
                            continue;
                        }
                    }
                    if let Some(entry) = reg_amounts.iter_mut().find(|(t, _)| t == token) {
                        entry.1 = entry.1.max(amount.0);
                    } else {
                        reg_amounts.push((token.clone(), amount.0));
                    }
                    storage_used.push(token);
                    spend = ok(add(spend, amount.0));
                    (GAS_STORAGE_DEPOSIT * TGAS, amount.0)
                }
                Op::FtTransferCall { token, receiver_id, amount, msg, gas } => {
                    if amount.0 == 0 || token == &me {
                        fail("E_BAD_OP");
                    }
                    // v1.6: a TokenCurve token is a venue by suffix of its allowlisted factory
                    let kind = kind_in(allow, receiver_id)
                        .or_else(|| venues::token_curve_kind(allow, receiver_id))
                        .unwrap_or_else(|| fail("E_BAD_DEX"));
                    // v1.7 (WP1, A-01 / UNR-C-01): a raw transfer only into Rhea classic, DCL, Plach or Adapter;
                    // a curve venue trades only through CurveBuy / CurveSell (its plan registers first)
                    if !matches!(
                        kind,
                        DexKind::RheaClassic | DexKind::RheaDcl | DexKind::Plach | DexKind::Adapter
                    ) {
                        fail(msg::E_RAW_TRANSFER);
                    }
                    // v1.7 (WP5 5d): the venue is on for this use (E_VENUE_OFF names it)
                    let row = &dsp().venue(receiver_id.as_str(), use_fire);
                    let ctx = Ctx {
                        self_id: &me,
                        wrap: &self.wrap,
                        token_in: token,
                        referrer: &self.fee.fee_recipient,
                    };
                    let s = ok(msg::parse(kind, msg, &ctx));
                    // v1.7 (WP1, A-11 / UNR-C-16, P-03): the actions on the input spend exactly the
                    // transfer on a fire, at most it on a device execute (whose buy fee is on what
                    // they spend)
                    let input =
                        if kind == DexKind::Plach { format!("nep141:{token}") } else { token.to_string() };
                    let spent = ok(msg::spend(
                        kind,
                        msg,
                        &input,
                        if ord.is_some() {
                            msg::Spend::Exact(amount.0)
                        } else {
                            msg::Spend::AtMost(amount.0)
                        },
                    ));
                    // v1.7 (WP5 5d): the venue's effective max_gas_tgas (default: 1.6.0's per-kind
                    // cap, Rhea 200, DCL 150, Plach 265, curves 250; a patch only lowers it)
                    if !platform::dispatch::Dispatch::gas_ok(row, gas.0, None) || gas.0 < MIN_SWAP_GAS * TGAS
                    {
                        fail("E_GAS");
                    }
                    if kind == DexKind::Plach {
                        dsp().programs(row, msg);
                    }
                    storage_targets.push(token.clone());
                    if let Ok(t) = s.out.parse::<AccountId>() {
                        storage_targets.push(t);
                    }
                    // v1.6 (routing C.3): no swap touches a Q a route holds in flight
                    chain::assert_free(token.as_str());
                    chain::assert_free(&s.out);
                    if let Some(o) = ord {
                        // v1.6: a presale deposit (symbolic min_out) is never an order fire
                        if !venues::orderable_kind(kind) {
                            fail("E_ORDER_OPS");
                        }
                        ok(check_order_swap(o, receiver_id, token, amount.0, &s));
                        order_swaps += 1;
                        tax_gate = dsp()
                            .tax_gate(&s.out, receiver_id.as_str(), o.min_out.0, s.min_out)
                            .map(|mut g| {
                                if kind == DexKind::Adapter {
                                    g.any_pair = true;
                                }
                                g
                            });
                        if relayer_fire && kind == DexKind::RheaDcl && s.out != self.wrap.as_str() {
                            if let Ok(out) = s.out.parse::<AccountId>() {
                                let reg_amt =
                                    reg_amounts.iter().find(|(t, _)| t == &out).map_or(0, |(_, a)| *a);
                                if reg_amt < MAX_STORAGE_DEPOSIT && !dcl_out.contains(&out) {
                                    dcl_out.push(out);
                                    dcl_ft_dex = Some(receiver_id.clone());
                                }
                            }
                        }
                    }
                    let (counted, f, base) = if token == &self.wrap {
                        proof = SwapProof::Wrap;
                        (amount.0, bps(spent, fee_bps), spent)
                    } else if s.out_is_near {
                        // v1.4.8 (UNR-A-01): an order fire's sell fee comes from the STORED
                        // order's min_out (the user's bound), never from the msg's min_out that
                        // the firing key chose (check_order_swap bounds that only from below).
                        // The settled wNEAR output is not observable in on_swap_settled, and
                        // an honest swap delivers >= the order's min_out, so this fee is
                        // <= fee_bps x the actual output. Device `execute` keeps its own msg
                        // bound (the device key is trusted with the balance, DR-1).
                        let base = ord.map_or(s.min_out, |o| o.min_out.0.min(s.min_out));
                        pays_wnear = msg::pays_wnear(kind, msg, &self.wrap);
                        (0, bps(base, fee_bps), base)
                    } else {
                        (0, 0, 0)
                    };
                    spend = ok(add(spend, counted));
                    swap = Some((amount.0, counted, f, base));
                    (gas.0, 1)
                }
                Op::PlachRegisterAssets { dex, asset_ids } => {
                    assert_kind(recover, dex, DexKind::Plach);
                    if asset_ids.is_empty()
                        || asset_ids.len() > MAX_PLACH_ASSETS
                        || asset_ids.iter().any(|a| a.is_empty() || a.len() > MAX_ASSET_ID_LEN)
                        || asset_ids.iter().any(|a| names_self(a, &me))
                    {
                        fail("E_BAD_OP");
                    }
                    // v1.7 (WP1, X-25, S6): a relayer fire registers only `near` and its order's own
                    // tokens (in, out, a Chain's Q), so a stolen key can't fill the paid Plach storage
                    if let (true, Some(o)) = (relayer_fire, ord) {
                        let own = |a: &String| {
                            a == "near"
                                || a.strip_prefix("nep141:").is_some_and(|t| {
                                    t == o.token_in.as_str()
                                        || t == o.token_out.as_str()
                                        || via_q.as_ref().is_some_and(|q| q.as_str() == t)
                                        || ro_mids.iter().any(|m| m.as_str() == t)
                                })
                        };
                        if !asset_ids.iter().all(own) {
                            fail("E_STORAGE_TARGET");
                        }
                    }
                    (GAS_REGISTER_ASSETS * TGAS, 1)
                }
                // v1.7 (DCL240-1, C70-01): removed. DCL 2.4.x has no storage_withdraw, so the
                // registration batch can only fail, and swaps need no DCL storage. The variant stays
                // so a stored or signed op of that kind decodes and is refused here, before anything
                Op::DexStorageDeposit { .. } => fail("E_BAD_OP"),
                Op::DexWithdraw { dex, token, amount } => {
                    let kind = kind_in(recover, dex);
                    if !matches!(kind, Some(DexKind::RheaClassic | DexKind::RheaDcl)) {
                        fail("E_BAD_DEX");
                    }
                    let bad_amount = match kind {
                        Some(DexKind::RheaClassic) => amount.is_some(),
                        _ => amount.is_some_and(|a| a.0 == 0),
                    };
                    if token == &me || bad_amount {
                        fail("E_BAD_OP");
                    }
                    // registering on the token being recovered is allowed in the same execute
                    storage_targets.push(token.clone());
                    (GAS_DCL_WITHDRAW * TGAS, 1)
                }
                Op::PlachWithdraw { dex, asset_id, amount } => {
                    assert_kind(recover, dex, DexKind::Plach);
                    if asset_id.is_empty()
                        || asset_id.len() > MAX_ASSET_ID_LEN
                        || amount.is_some_and(|a| a.0 == 0)
                        || names_self(asset_id, &me)
                    {
                        fail("E_BAD_OP");
                    }
                    if let Some(t) = asset_id.strip_prefix("nep141:").and_then(|t| t.parse().ok()) {
                        storage_targets.push(t);
                    }
                    (GAS_PLACH_WITHDRAW * TGAS, 1)
                }
                Op::ShardsBuy { token, amount, min_out, gas, pay } => {
                    assert_shards(allow, token);
                    let row = &dsp().venue(token.as_str(), use_fire);
                    chain::assert_free(token.as_str());
                    // v1.7 (A-04 P2): the paying token (wNEAR by default)
                    let payer = pay.as_ref().unwrap_or(&self.wrap);
                    if amount.0 == 0 || min_out.0 == 0 || payer == &me || payer == token {
                        fail("E_BAD_OP");
                    }
                    chain::assert_free(payer.as_str());
                    if !platform::dispatch::Dispatch::gas_ok(row, gas.0, None) || gas.0 < MIN_SWAP_GAS * TGAS
                    {
                        fail("E_GAS");
                    }
                    storage_targets.push(token.clone());
                    let s = Swap { out_is_near: false, min_out: min_out.0, out: token.to_string() };
                    if let Some(o) = ord {
                        ok(check_order_swap(o, token, payer, amount.0, &s));
                        order_swaps += 1;
                    }
                    if payer == &self.wrap {
                        // wNEAR input through wrap.ft_transfer_call: wrap's resolve reports what was used
                        spend = ok(add(spend, amount.0));
                        swap = Some((amount.0, amount.0, bps(amount.0, fee_bps), amount.0));
                        proof = SwapProof::Wrap;
                    } else {
                        // v1.7 (A-04 P2): paid in Q: no NEAR leg (F-04), the payer's resolve reports the use
                        swap = Some((amount.0, 0, 0, 0));
                        proof = SwapProof::Token;
                    }
                    (gas.0, 1)
                }
                Op::ShardsSell { token, amount, min_out, gas } => {
                    assert_shards(allow, token);
                    let row = &dsp().venue(token.as_str(), use_fire);
                    chain::assert_free(token.as_str());
                    if amount.0 == 0 || min_out.0 == 0 {
                        fail("E_BAD_OP");
                    }
                    // the family's max_gas_tgas, never above a sell's own compiled 100 TGas
                    let cap = Some(MAX_SWAP_GAS_SHARDS_SELL);
                    if !platform::dispatch::Dispatch::gas_ok(row, gas.0, cap) || gas.0 < MIN_SWAP_GAS * TGAS {
                        fail("E_GAS");
                    }
                    storage_targets.push(token.clone());
                    let s = Swap { out_is_near: true, min_out: min_out.0, out: self.wrap.to_string() };
                    if let Some(o) = ord {
                        ok(check_order_swap(o, token, token, amount.0, &s));
                        order_swaps += 1;
                    }
                    // Reserved (maximum pre-check) fee, as for every sell to NEAR: bps of the user's
                    // bound (UNR-A-01: the stored order's min_out for a fire). What is charged is
                    // bps of the credited output that actually arrived (on_shards_settled).
                    let base = ord.map_or(min_out.0, |o| o.min_out.0.min(min_out.0));
                    swap = Some((amount.0, 0, bps(base, fee_bps), base));
                    proof = SwapProof::ShardsSell;
                    shards_sell = Some(token.clone());
                    // + the settle chain on_shards_sold schedules (withdraw_quote + callback), above
                    // the GAS_CALLBACK the swap callback is budgeted with below; 2 x 1 yocto
                    (gas.0 + (GAS_SHARDS_SOLD_CB - GAS_CALLBACK) * TGAS, 2)
                }
                Op::ShardsWithdrawQuote { token } => {
                    assert_shards(recover, token);
                    (GAS_SHARDS_WITHDRAW * TGAS, 1)
                }
                Op::CurveBuy(t) | Op::CurveSell(t) => {
                    let vctx = venues::Ctx {
                        me: &me,
                        wrap: &self.wrap,
                        fee_bps,
                        now_ns: now,
                        order_min_out: ord.map(|o| o.min_out.0),
                        table: allow,
                    };
                    let buy = matches!(op, Op::CurveBuy(_));
                    // v1.7 (WP1, MS6): a relayer fire's Kelytra setup is one side deposit to the launch
                    // token and one to the exchange; past either target's limit the fire trades
                    // without it (the client sets it only for an unregistered account). A Nira NEAR
                    // buy's setup is no side deposit (setup_targets: None, kept as signed): its 0.02 N
                    // rides in the buy's own deposit, which a failed buy returns whole and a fill
                    // spends once (it consumes the order), counted in the plan's spend
                    let kel =
                        (relayer_fire && t.setup).then(|| venues::kelytra::setup_targets(allow, t)).flatten();
                    let t = &match (kel.clone(), fire.as_mut()) {
                        (Some(targets), Some((id, rf, _))) => {
                            // review m4: one entry per deposit (the exchange twice), all or none
                            let mut taken = rf.clone();
                            let ok_all = fires::takes_all(&mut taken, &targets, side_limit);
                            if ok_all {
                                *rf = taken;
                            } else {
                                // one skipped event per target that has too little room for its deposits
                                for (i, x) in targets.iter().enumerate() {
                                    if targets[..i].contains(x) {
                                        continue;
                                    }
                                    let need: Vec<AccountId> =
                                        targets.iter().filter(|y| *y == x).cloned().collect();
                                    if !fires::takes_all(&mut rf.clone(), &need, side_limit) {
                                        fires::side_skipped(*id, x);
                                    }
                                }
                            }
                            venues::CurveTrade { setup: ok_all, ..t.clone() }
                        }
                        _ => t.clone(),
                    };
                    let p = ok(venues::plan(allow, buy, t, &vctx));
                    // MS6 / UNR-C-01: Aidols-family storage pre-calls are never silently dropped on a
                    // relayer fire and are never exempt via `setup: true`; past limit, fail closed.
                    if let (true, None, Some((_, rf, _))) = (relayer_fire, kel.as_ref(), fire.as_mut()) {
                        let trade = p.calls.last().map(|c| c.receiver.clone());
                        for c in &p.calls {
                            let pre = c.method == "storage_deposit" && Some(&c.receiver) != trade.as_ref();
                            if pre && !rf.take_side(&c.receiver, side_limit) {
                                fail(fires::E_OUTPUT_STORAGE);
                            }
                        }
                    }
                    // §5.14 design 10: the trade call pays native NEAR to the pad (a payable buy, a
                    // Nearrr buy's later call); a Kelytra buy wraps it (its setup's registrations are
                    // side deposits)
                    native_trade = match p.settle {
                        venues::Settle::NearrrTax { .. } => true,
                        venues::Settle::Kelytra { .. } => false,
                        _ => p.calls.last().is_some_and(|c| c.deposit > 1 && c.receiver != self.wrap),
                    };
                    let row = &dsp().venue(t.venue.as_str(), use_fire);
                    if !platform::dispatch::Dispatch::gas_ok(row, t.gas.0, None) {
                        fail("E_GAS");
                    }
                    // v1.7 (WP5 5e): an overlay Kelytra / Nearrr entry's callbacks name it by id
                    // (plan §3.3); a base entry's carry its index, as 1.6.0
                    curve_entry = row.overlay().then(|| row.frozen()).flatten().map(|f| f.id);
                    storage_targets.extend(p.storage.iter().cloned());
                    chain::assert_free(p.token_in.as_str());
                    chain::assert_free(&p.swap.out);
                    // R2-05: a Nearrr buy holds its output token until its settle (refund proof)
                    venues::factory::lock_output(&p, client_order_id);
                    if let Some(o) = ord {
                        if !p.orderable {
                            fail("E_ORDER_OPS");
                        }
                        ok(check_order_swap(o, &p.order_dex, &p.token_in, t.amount.0, &p.swap));
                        order_swaps += 1;
                    }
                    // AUDIT-T0: a token0 buy's fill size is the user's stored max_out
                    if let Some((id, ..)) = order.as_ref() {
                        ok(venues::order_terms::check(*id, t.max_out));
                    }
                    spend = ok(add(spend, p.spend));
                    swap = Some((t.amount.0, p.counted, p.fee, p.fee_base));
                    proof = SwapProof::from_curve(p.settle);
                    // A1 review: every planned call beyond the first is one more action (its fee
                    // is pre-charged from the prepaid gas like the per-op GAS_PER_ACTION below)
                    let extra = (p.calls.len() as u64).saturating_sub(1) * GAS_PER_ACTION * TGAS;
                    let r = (p.gas.saturating_add(extra), p.native_out);
                    pays_wnear = p.pays_wnear;
                    curve = Some(p);
                    r
                }
                Op::Chain(c) => {
                    // v1.7 (WP5 5d): a new 1Click route (a device's IntentsFund leg 2; an order fire
                    // can't fund one, check_chain) is a new entry on INTENTS_ROUTES
                    if ord.is_none() && matches!(c.leg2, chain::ChainLeg::IntentsFund { .. }) {
                        dsp().require(platform::model::F_INTENTS_ROUTES);
                    }
                    let e = self.route_env(&me, now, fee_bps, allow);
                    let p = ok(chain::check_chain(&e, c, ord.is_some(), ord.map(|o| o.min_out.0)));
                    // v1.7 (WP5 5d): both legs on venues on for a Chain leg (and a relayer fire),
                    // within their effective gas; a relayer's leg 2 at or above its venue's floor
                    dsp().chain_legs(c, &p, relayer_fire);
                    // v1.7 (WP5 5e): the legs' rows, frozen into the Chain's callbacks
                    chain_venues = [Some(&p.l1), p.l2.as_ref()]
                        .into_iter()
                        .flatten()
                        .map(|l| dsp().frozen(l.dex.as_str()).unwrap_or_else(|| fail("E_BAD_DEX")))
                        .collect();
                    // V16-08: a route id is unique while the route lives
                    ok(chain::check_route_id(client_order_id, ord.is_some()));
                    // v1.7 (A-02): a 1Click leg 2 lists a new route: refused before leg 1 moves anything
                    // when `max_listed_routes` is reached (on_chain_mid checks again). W20: past it, the op closes
                    // the expired routes the room needs (step 6); refused here when there are not that many
                    if matches!(c.leg2, chain::ChainLeg::IntentsFund { .. }) {
                        room = self.listing_need();
                        if room > 0 && room > chain::expired_listed() {
                            fail("E_ROUTES_FULL");
                        }
                    }
                    chain_out = Some((c.q.clone(), p.token_out.clone()));
                    // v1.6 rev 2: q, the input and the output may be registered in the same execute
                    for t in [c.q.as_str(), &p.token_in, &p.token_out] {
                        chain::assert_free(t);
                        if let Ok(t) = t.parse::<AccountId>() {
                            storage_targets.push(t);
                        }
                    }
                    if let (Some(o), Some((id, ..))) = (ord, order.as_ref()) {
                        ok(chain::check_chain_order(o, chain::load_via(*id).as_ref(), c, &p));
                        // AUDIT-T0: a curve leg 1's max_out is the stored one; leg 2 never has one
                        if let chain::ChainLeg::CurveBuy(t) = &c.leg1 {
                            ok(venues::order_terms::check(*id, t.max_out));
                        }
                        if matches!(&c.leg2, chain::ChainLeg::CurveBuy(t) if t.max_out.is_some()) {
                            fail("E_ORDER_MISMATCH");
                        }
                        order_swaps += 1;
                        let (l2_dex, l2_min) =
                            p.l2.as_ref().map_or((String::new(), 0), |l| (l.dex.to_string(), l.min_out));
                        let l2_is_adapter =
                            p.l2.as_ref().is_some_and(|l| dex_kind_of(&l.dex) == Some(DexKind::Adapter));
                        tax_gate = dsp()
                            .tax_gate(&p.token_out, &l2_dex, o.min_out.0, l2_min)
                            .map(|g| venues::tax::Gate {
                                native_out: U128(p.native_out),
                                any_pair: l2_is_adapter,
                                ..g
                            });
                        // the Chain's budget with its gate at the template's view gas (check_chain
                        // budgeted the compiled 5 TGas view)
                        if let Some(g) = tax_gate.as_ref() {
                            let gated = p.gas.saturating_add(venues::tax::gate_extra(g) * TGAS);
                            if gated > chain::MAX_CHAIN_GAS * TGAS {
                                fail(chain::E_CHAIN_GAS);
                            }
                        }
                    }
                    // MS6 / UNR-C-01: never drop an Aidols-family leg's storage pre-call; fail closed.
                    if let (true, Some((_, rf, _))) = (relayer_fire, fire.as_mut()) {
                        let e = self.route_env(&me, now, fee_bps, allow);
                        for x in chain::leg_pre_calls(&e, c) {
                            if !rf.take_side(&x, side_limit) {
                                fail(fires::E_OUTPUT_STORAGE);
                            }
                        }
                    }
                    if relayer_fire {
                        for l in [Some(&p.l1), p.l2.as_ref()].into_iter().flatten() {
                            if dex_kind_of(&l.dex) == Some(DexKind::RheaDcl) && l.out != self.wrap.as_str() {
                                if let Ok(out) = l.out.parse::<AccountId>() {
                                    let reg_amt =
                                        reg_amounts.iter().find(|(t, _)| t == &out).map_or(0, |(_, a)| *a);
                                    if reg_amt < MAX_STORAGE_DEPOSIT && !dcl_out.contains(&out) {
                                        dcl_out.push(out);
                                    }
                                }
                            }
                        }
                        if !dcl_out.is_empty() {
                            let mut outs = vec![c.q.clone()];
                            for s in [&p.token_in, &p.token_out] {
                                if let Ok(t) = s.parse::<AccountId>() {
                                    if !outs.contains(&t) {
                                        outs.push(t);
                                    }
                                }
                            }
                            dcl_chain = Some((p.gas, p.native_out, outs));
                        }
                    }
                    pays_wnear = match &c.leg2 {
                        chain::ChainLeg::FtTransferCall { receiver_id, msg: m, .. } => {
                            dex_kind_of(receiver_id).is_some_and(|k| msg::pays_wnear(k, m, &self.wrap))
                        }
                        chain::ChainLeg::PlachSwap { swaps, .. } => {
                            swaps.last().is_some_and(|h| h.asset_out == format!("nep141:{}", self.wrap))
                        }
                        chain::ChainLeg::CurveSell(_) => p.l2.as_ref().is_some_and(|l| l.pays_wnear),
                        _ => false,
                    };
                    // §5.14 design 10: leg 1 pays native NEAR to a payable venue (a curve buy, Plach)
                    native_trade = p.l1.measured.is_some() || p.l1.proof == "plach_near";
                    // AUDIT-S1: a curve leg's storage / buy extra counts too (never returned)
                    spend = ok(add(spend, ok(add(p.counted, p.extra_spend))));
                    swap = Some((p.l1.amount, p.counted, p.fee, p.fee_base));
                    proof = SwapProof::of_leg(p.l1.proof);
                    route = Some((op.clone(), None));
                    (p.gas, p.native_out)
                }
                Op::IntentsSwap(s) => {
                    // v1.7 (WP5 5d): a new 1Click route is a new entry on INTENTS_ROUTES (an order
                    // fire is refused E_ORDER_OPS below); its continuation never asks
                    if ord.is_none() {
                        dsp().require(platform::model::F_INTENTS_ROUTES);
                    }
                    // never from an order fire (owner decision: the relayer can't fund 1Click)
                    let e = self.route_env(&me, now, fee_bps, allow);
                    // v1.7 (A-03): the signed deadline at most `max_quote_deadline_h` out (grandfathered)
                    let cap =
                        chain::quote::deadline_cap_ns(dsp().limit(platform::model::L_MAX_QUOTE_DEADLINE_H));
                    let ip = ok(chain::exec::check_intents_swap(&e, s, ord.is_some(), cap));
                    // v1.7 (WP5 5d): a new route's continuation venues are on for a leg
                    // (review nit 6: as the relayer will fire them, so no route opens on a venue
                    // its continuation would be refused)
                    for v in s.cont.dexes.iter() {
                        dsp().venue(v.as_str(), platform::dispatch::Use::leg(true));
                    }
                    // V16-08: a route id is unique while the route lives
                    ok(chain::check_route_id(client_order_id, false));
                    // v1.7 (A-02): a new route is listed only under `max_listed_routes`. W20: past it, the op closes
                    // the expired routes the room needs (step 6); refused here when there are not that many
                    room = self.listing_need();
                    if room > 0 && room > chain::expired_listed() {
                        fail("E_ROUTES_FULL");
                    }
                    // v1.6 rev 2: a continuation can't register storage, so this signed execute
                    // may (StorageDeposit ops before it: q and the continuation's output)
                    storage_targets.push(s.q.clone());
                    storage_targets.push(s.cont.token_out.clone());
                    let amount = ip.quote.amount;
                    spend = ok(add(spend, amount));
                    swap = Some((amount, amount, ip.fee, amount));
                    proof = SwapProof::Wrap;
                    route = Some((op.clone(), Some(ip)));
                    ((chain::exec::GAS_VERIFIER + chain::GAS_CHAIN_CB + chain::GAS_ACTION) * TGAS, 1)
                }
                Op::IntentsPull(_) | Op::IntentsConvert { .. } => fail("E_BAD_OP"),
                // v1.6 (F-01): restrict-only veto, applied in step 7; moves nothing
                Op::CancelAutoUpgrade {} => (0, 0),
                // v1.7 (WP5 5c): platform-config controls stand alone (the R2-03 path in execute)
                Op::VetoConfig { .. }
                | Op::SetFollow { .. }
                | Op::DisableVenue { .. }
                | Op::PauseAutomation {} => fail("E_BAD_OP"),
                // v1.7 (WP10): the automation-slot ops stand alone (execute)
                Op::RotateAutomation { .. } | Op::ResumeAutomation {} => fail("E_BAD_OP"),
                // v1.7 (WP6, P-01): checked against the venue's entry (venue_storage.rs)
                Op::VenueStorageDeposit { venue, amount } => {
                    let (t, g) = venue_storage::plan(dsp(), venue, amount.0);
                    spend = ok(add(spend, amount.0));
                    top_ups.push(t);
                    (g, amount.0)
                }
                // v1.7 (WP6, O-01): order edits stand alone (execute)
                Op::UpdateOrder(_) => fail("E_BAD_OP"),
                // v1.7 (C70-42 slice B, B2 - B4; spec §2.1): a route on a device (an order fire never carries one:
                // check_order_op). What is not built (a leg paying token_out in forced wNEAR outside the last layer) is
                // refused before anything moves
                Op::Route(r) => {
                    let e = self.route_env(&me, now, fee_bps, allow);
                    let p = ok(chain::route::check_route(&e, r));
                    if !chain::route::built(&e, r) {
                        fail(chain::route::E_ROUTE_NOT_BUILT);
                    }
                    if let Some(o) = ord {
                        route_rates = ok(chain::route::check_route_order(o, ro_loaded.as_ref(), r, &p));
                        order_swaps += 1;
                    }
                    if let (true, Some((_, rf, _))) = (relayer_fire, fire.as_mut()) {
                        for x in chain::route::route_pre_calls(&e, r) {
                            if !rf.take_side(&x, side_limit) {
                                fail(fires::E_OUTPUT_STORAGE);
                            }
                        }
                    }
                    // step 1: every leg (as sent; a later layer's at a probe of 1 and 1, as rule 9 reads it) on a
                    // venue on for a leg, within its effective gas; each venue's row frozen once
                    let mids: Vec<AccountId> =
                        r.layers.iter().flat_map(|l| &l.mids).map(|m| m.token.clone()).collect();
                    route_rebases = if ord.is_some() { mids.len() as u64 } else { 0 };
                    let tok = |i: u8, end: &AccountId| {
                        if i == 0 {
                            end.clone()
                        } else {
                            mids[usize::from(i) - 1].clone()
                        }
                    };
                    let sent: Vec<chain::ChainLeg> = r
                        .layers
                        .iter()
                        .enumerate()
                        .flat_map(|(k, l)| l.legs.iter().map(move |g| (k, g)))
                        .map(|(k, l)| {
                            let (amount, min) = match &l.input {
                                chain::route::LegIn::Exact { amount, min_out } => (amount.0, min_out.0),
                                chain::route::LegIn::Share { .. } => (1, 1),
                            };
                            let (tin, tout) = (tok(l.from, &r.token_in), tok(l.to, &r.token_out));
                            ok(chain::route::lower(&e, &l.leg, k == 0, &tin, &tout, amount, min))
                        })
                        .collect();
                    dsp().route_legs(&sent, &p, relayer_fire, r.layers[0].legs.len());
                    route_lg = p.legs.iter().map(|l| l.gas).collect();
                    route_l0_dexes = p.legs[..r.layers[0].legs.len()]
                        .iter()
                        .map(|l| l.dex.to_string())
                        .collect();
                    for l in &p.legs {
                        if !chain_venues.iter().any(|v| v.id == l.dex) {
                            chain_venues
                                .push(dsp().frozen(l.dex.as_str()).unwrap_or_else(|| fail("E_BAD_DEX")));
                        }
                    }
                    if relayer_fire {
                        for l in &p.legs {
                            if dex_kind_of(&l.dex) == Some(DexKind::RheaDcl) && l.out != self.wrap.as_str() {
                                if let Ok(out) = l.out.parse::<AccountId>() {
                                    let reg_amt = reg_amounts
                                        .iter()
                                        .find(|(t, _)| t == &out)
                                        .map_or(0, |(_, a)| *a);
                                    if reg_amt < MAX_STORAGE_DEPOSIT && !dcl_out.contains(&out) {
                                        dcl_out.push(out);
                                    }
                                }
                            }
                        }
                    }
                    // step 2, plan §2.5: the route's id and every id its holds live under
                    ok(chain::check_route_ids(client_order_id, mids.len(), ord.is_some()));
                    // v1.7 (B5, Ruling 4; UNR-E-16): the flight's worst storage, staked below (`stake::take`); an order
                    // fire can write `<rid>:<m>`, excess `<rid>:x<m>`, AND up to `M` rebased orders + post-rebase `rv`/`uw`.
                    if !mids.is_empty() {
                        let rebase_base: u64 = if let Some(o) = ord {
                            let ord_b = near_sdk::borsh::to_vec(o).map_or(0, |v| v.len() as u64);
                            let bld_b = builder
                                .as_ref()
                                .map_or(0, |b| 40 + 10 + near_sdk::borsh::to_vec(b).map_or(0, |v| v.len() as u64));
                            let ro_b = ro_loaded
                                .as_ref()
                                .map_or(0, |c| 40 + 10 + near_sdk::borsh::to_vec(c).map_or(0, |v| v.len() as u64));
                            // Per-middle rebased order base: oi(16) + o<nid>(49+ord_b) + ob + rb(50+32+rid+4) + max(rr=82, ro+8)
                            16 + (49 + ord_b) + bld_b + (96 + client_order_id.len() as u64) + ro_b.saturating_add(8).max(82)
                        } else {
                            0
                        };
                        let settle_tail = if ord.is_some() { chain::rebase::SETTLE_TAIL_BYTES } else { 0 };
                        route_held = mids
                            .iter()
                            .enumerate()
                            .map(|(m, t)| {
                                let base = chain::held_bytes(
                                    &format!("{client_order_id}:{}", m + 1),
                                    t,
                                    &r.token_in,
                                );
                                if let Some(o) = ord {
                                    let tok_grow = t.as_str().len().saturating_sub(o.token_in.as_str().len()) as u64;
                                    base + chain::held_bytes(
                                        &format!("{client_order_id}:x{}", m + 1),
                                        t,
                                        &r.token_in,
                                    ) + chain::HELD_INDEX_BYTES
                                        + rebase_base
                                        + tok_grow
                                } else {
                                    base
                                }
                            })
                            .sum::<u64>()
                            + chain::HELD_INDEX_BYTES
                            + settle_tail;
                    }
                    // step 3: token_in, token_out and every middle free, and storage targets
                    for t in [&r.token_in, &r.token_out].into_iter().chain(&mids) {
                        chain::assert_free(t.as_str());
                        storage_targets.push(t.clone());
                    }
                    // step 6 (C70-85): every middle registered in this execute (it lands on the account between layers)
                    route_out.extend(mids.iter().cloned());
                    // step 6 (C70-85): token_out registered in this execute, unless wNEAR or a Nira position
                    let held = r
                        .layers
                        .iter()
                        .flat_map(|l| &l.legs)
                        .any(|l| l.to == 0 && matches!(&l.leg, chain::ChainLeg::CurveBuy(t) if nira(t)));
                    if r.token_out != self.wrap && !held {
                        route_out.push(r.token_out.clone());
                    }
                    let first = &r.layers[0].legs;
                    let infos = &p.legs[..first.len()];
                    // §5.14 design 10: a layer 1 leg pays native NEAR to a payable venue (a curve buy, Plach)
                    native_trade = infos.iter().any(|l| l.measured.is_some() || l.proof == "plach_near");
                    let ft: Vec<bool> = first
                        .iter()
                        .zip(infos)
                        .map(|(l, li)| chain::route::ft_spend(&l.leg, Some(li.proof)))
                        .collect();
                    let near_in = r.token_in == self.wrap;
                    route_wnear = near_in && ft.contains(&true);
                    // step 5, spec §4.1: a buy counts layer 1's NEAR (+ the legs' extra spend) and reserves the fee on
                    // it; a sell reserves it on min_final (or order floor); token -> token, none
                    let amount = r.amount.0;
                    let extra = infos.iter().fold(0u128, |s, l| s.saturating_add(l.extra_spend));
                    let (counted, base) = if near_in {
                        (amount, amount)
                    } else if r.token_out == self.wrap {
                        (0, ord.map_or(r.min_final.0, |o| r.min_final.0.min(o.min_out.0)))
                    } else {
                        (0, 0)
                    };
                    spend = ok(add(spend, ok(add(counted, extra))));
                    swap = Some((amount, counted, bps(base, fee_bps), base));
                    // plan §2.4, the route proof: Wrap / Token when every layer 1 leg is an ft_transfer_call on
                    // token_in (its resolve proves a refund); otherwise the route's unproven proof, CurveOut (only a
                    // Failed receipt reopens; CTO ruling 2, 26 Nov)
                    proof = match (ft.iter().all(|f| *f), near_in) {
                        (true, true) => SwapProof::Wrap,
                        (true, false) => SwapProof::Token,
                        (false, _) => SwapProof::CurveOut,
                    };
                    // B4 (plan §2.4, CTO Q6): a wNEAR-forced token_out leg (only in the last layer: `built`) makes the
                    // route's proceeds partly wNEAR, measured from here to its settle; its fee hop may then unwrap the fee
                    // from that measured credit (FeeHop::Wnear), never from wNEAR the account held before
                    route_measure =
                        chain::route::legs_of(r).iter().any(|(_, l)| chain::route::wnear_out(&e, l));
                    pays_wnear = route_measure;
                    route = Some((op.clone(), None));
                    let native = infos.iter().fold(0u128, |s, l| s.saturating_add(l.native_out.max(1)));
                    let total_gas = chain::route::route_gas_at(r, &p.legs, route_rebases)
                        .filter(|g| *g <= chain::MAX_CHAIN_GAS * TGAS)
                        .unwrap_or_else(|| fail("E_GAS"));
                    if let Some(o) = ord {
                        let mut out_dexes: Vec<String> = vec![];
                        let mut out_has_adapter = false;
                        for ((_, l), li) in chain::route::legs_of(r).iter().zip(&p.legs) {
                            if l.to == 0 {
                                if dex_kind_of(&li.dex) == Some(DexKind::Adapter) {
                                    out_has_adapter = true;
                                }
                                let d_str = li.dex.to_string();
                                if !out_dexes.contains(&d_str) {
                                    out_dexes.push(d_str);
                                }
                            }
                        }
                        if let Some(primary) = out_dexes.first() {
                            tax_gate = dsp()
                                .tax_gate(r.token_out.as_str(), primary, o.min_out.0, r.min_final.0)
                                .map(|g| venues::tax::Gate {
                                    native_out: U128(native),
                                    any_pair: out_has_adapter,
                                    ..g
                                });
                            route_extra_dexes = out_dexes.into_iter().skip(1).collect();
                        }
                        if let Some(g) = tax_gate.as_ref() {
                            let gated = total_gas.saturating_add(venues::tax::gate_extra(g) * TGAS);
                            if gated > chain::MAX_CHAIN_GAS * TGAS {
                                fail(chain::E_CHAIN_GAS);
                            }
                        }
                    }
                    route_total_gas = total_gas;
                    if !dcl_out.is_empty() {
                        route_dcl_info = Some((total_gas, native));
                    }
                    (total_gas, native)
                }
                Op::CurveClaim(cl) => {
                    let vctx = venues::Ctx {
                        me: &me,
                        wrap: &self.wrap,
                        fee_bps,
                        now_ns: now,
                        order_min_out: None,
                        table: recover,
                    };
                    let (c, sp) = ok(venues::plan_claim(recover, cl, &vctx));
                    // v1.7 (plan §3.4): every claim brings funds back and runs on a switched-off
                    // venue, except a Kelytra deposit, which sends new funds in
                    if matches!(
                        cl.action,
                        venues::ClaimAction::KelytraDeposit
                            | venues::ClaimAction::MemeCookingRegister
                            | venues::ClaimAction::KelytraRegister
                    ) {
                        dsp().venue(cl.venue.as_str(), platform::dispatch::Use::TRADE);
                    }
                    spend = ok(add(spend, sp));
                    if let Some(t) = &cl.token {
                        // R2-05: the only claim that sends its token (`t.ft_transfer_call` to the
                        // exchange); every other claim's token comes in or is a storage target
                        if cl.action == venues::ClaimAction::KelytraDeposit {
                            chain::assert_free(t.as_str());
                        }
                        storage_targets.push(t.clone());
                    }
                    (c.gas, c.deposit)
                }
                Op::PlachDepositNear { dex, amount, msg, gas } => {
                    assert_kind(allow, dex, DexKind::Plach);
                    let row = &dsp().venue(dex.as_str(), use_fire);
                    if amount.0 == 0 {
                        fail("E_BAD_OP");
                    }
                    let s = ok(msg::parse_plach_near(msg, &me, &self.wrap, &self.fee.fee_recipient));
                    // v1.7 (WP1, P-03, A-11): the swaps on `near` spend exactly the deposit on a fire,
                    // at most it on a device execute (whose fee is on what they spend)
                    let spent = ok(msg::spend(
                        DexKind::Plach,
                        msg,
                        "near",
                        if ord.is_some() {
                            msg::Spend::Exact(amount.0)
                        } else {
                            msg::Spend::AtMost(amount.0)
                        },
                    ));
                    native_trade = true;
                    chain::assert_free(&s.out);
                    if !platform::dispatch::Dispatch::gas_ok(row, gas.0, None) || gas.0 < MIN_SWAP_GAS * TGAS
                    {
                        fail("E_GAS");
                    }
                    dsp().programs(row, msg);
                    if let Ok(t) = s.out.parse::<AccountId>() {
                        storage_targets.push(t);
                    }
                    if let Some(o) = ord {
                        ok(check_order_swap(o, dex, &self.wrap, amount.0, &s));
                        order_swaps += 1;
                        tax_gate = dsp().tax_gate(&s.out, dex.as_str(), o.min_out.0, s.min_out);
                    }
                    spend = ok(add(spend, amount.0));
                    swap = Some((amount.0, amount.0, bps(spent, fee_bps), spent));
                    proof = SwapProof::PlachNear;
                    (gas.0, amount.0)
                }
            };
            gas = gas
                .checked_add(g)
                .and_then(|x| x.checked_add(GAS_PER_ACTION * TGAS))
                .unwrap_or_else(|| fail("E_GAS"));
            native_out = ok(add(native_out, n));
        }
        if storage_used.iter().any(|t| !storage_targets.contains(t) && kind_in(recover, t).is_none()) {
            fail("E_STORAGE_TARGET");
        }
        if ord.is_some() && order_swaps != 1 {
            fail("E_ORDER_OPS");
        }
        // v1.7 (C70-85; contracts/tests/tests/dcl.rs `dcl_buy_output_unregistered_measured`: DCL 2.4.2 parks an
        // output sent to an unregistered account in its owner-only lostfound, fee still charged): a relayer fire
        // carries a StorageDeposit of its order's token_out when not wNEAR, and any execute holding a Chain one
        // of Q and of the Chain's final output when not wNEAR (a relayer Chain's is its order's token_out,
        // check_chain_order). Refused here, before any promise; the amount is free (0 for a registered token).
        // These deposits (at most 2) don't count toward MAX_OPS; their gas counts as any op's
        let mut must: Vec<&str> = fire_out.iter().map(|t| t.as_str()).collect();
        if let Some((q, out)) = &chain_out {
            must.push(q.as_str());
            if out != self.wrap.as_str() && !out_held {
                must.push(out);
            }
        }
        must.extend(route_out.iter().map(|t| t.as_str()));
        must.sort_unstable();
        must.dedup();
        let registers = |t: &&str| {
            ops.iter().any(|o| matches!(o, Op::StorageDeposit { token, .. } if token.as_str() == *t))
        };
        if !must.iter().all(registers) {
            fail(fires::E_OUTPUT_STORAGE);
        }
        let n_ops = ops.len() - must.len();
        let fee = swap.map_or(0, |s| s.2);
        if swap.is_some() {
            gas = gas.checked_add((GAS_CALLBACK + GAS_PER_ACTION) * TGAS).unwrap_or_else(|| fail("E_GAS"));
        }
        // v1.7 (C70-40): the builder's fee, reserved as ours: `f` (the lower of the request, the owner's
        // approval and the live `builder_max_fee`) of our fee's base, counted, held and refunded by the same
        // rules. No base (a Q-paid buy, a token -> token swap, a presale deposit): nothing, as ours
        let bsettle = match (builder, swap) {
            (Some(r), Some((.., base))) if base > 0 => {
                let lim = d.as_ref().map_or_else(
                    || self.route_limit(platform::model::L_BUILDER_MAX_FEE),
                    |d| d.limit(platform::model::L_BUILDER_MAX_FEE),
                );
                builder::effective(&r, lim)
                    .map(|b| builder::SettleBuilder { fee: U128(builder::fee_of(base, b.f)), b: b.b, f: b.f })
                    .filter(|b| b.fee.0 > 0)
            }
            _ => None,
        };
        let bfee = bsettle.as_ref().map_or(0, |b| b.fee.0);
        let bgas = if bsettle.is_some() { builder::GAS_BUILDER } else { 0 };
        gas = gas.checked_add(bgas * TGAS).unwrap_or_else(|| fail("E_GAS"));
        // v1.6 (taxed tokens): a gated fire also attaches the tax view + its gate callback
        if let Some(g) = tax_gate.as_ref() {
            gas = gas.checked_add(venues::tax::gate_extra(g) * TGAS).unwrap_or_else(|| fail("E_GAS"));
        }
        // v1.7 (WP6, W-01 U1): a wNEAR-paid swap of what this execute wrapped, with AUTO_UNWRAP on at
        // this entry (frozen in the settle), turns its refund back into NEAR. Its settle gets the
        // unwrap's gas when the prepaid has room for it (never an E_GAS: else the settle records
        // the refund for `unwrap_pending`). A Chain's or an IntentsSwap's settle runs inside their
        // own budgets (the unwrap fits where their unspent gas allows, else `uw`)
        let wrapped = match &d {
            Some(d)
                if swap.is_some()
                    && (proof == SwapProof::Wrap || route_wnear)
                    && d.feature(platform::model::F_AUTO_UNWRAP) =>
            {
                wrapped_in
            }
            _ => 0,
        };
        let wrap_separate = route.is_some() || tax_gate.is_some() || !dcl_out.is_empty();
        // v1.7 (C70-35, owner Q9): a sell whose venue pays wNEAR (a RevShare curve sell, a Kelytra sell), with
        // AUTO_UNWRAP on at this entry (frozen in the settle), unwraps what it credited at its settle (unwrap.rs, the
        // sell rule). Its gas is part of this execute's need (E_GAS without it, nothing moved). A RevShare sell also
        // measures its credit (a wNEAR view beside the sell, one after it) under the measure lock
        // v1.7 (C70-42 slice B, B4): a route with a wNEAR-forced token_out leg by the same rule, its measure window from
        // this execute to its settle (chain/exec.rs `dispatch_route`, `route_end`)
        let auto_unwrap = d.as_ref().is_some_and(|d| d.feature(platform::model::F_AUTO_UNWRAP));
        let unwrap_out =
            route_measure || (auto_unwrap && curve.as_ref().is_some_and(|p| p.settle.pays_wnear_out()));
        let measure = route_measure
            || (auto_unwrap
                && curve.as_ref().is_some_and(|p| {
                    p.settle.pays_wnear_out() && matches!(p.settle, venues::Settle::Out { .. })
                }));
        let unwrap_cb = match (unwrap_out, measure, auto_unwrap) {
            (false, _, _) => 0,
            (true, false, true) => unwrap::SELL_UNWRAP_TGAS,
            (true, true, true) => unwrap::SELL_UNWRAP_TGAS + unwrap::MEASURE_CB_TGAS,
            (true, true, false) => unwrap::MEASURE_CB_TGAS,
            (true, false, false) => 0,
        };
        if unwrap_out {
            let extra = if auto_unwrap { unwrap::SELL_UNWRAP_TGAS } else { 0 }
                + if measure { unwrap::MEASURE_TGAS } else { 0 };
            gas = gas.checked_add(extra * TGAS).unwrap_or_else(|| fail("E_GAS"));
        }
        if !dcl_out.is_empty() {
            let dcl_gate_gas =
                (dcl_out.len() as u64) * (GAS_VIEW + GAS_PER_ACTION) + GAS_CALLBACK + 2 * GAS_PER_ACTION;
            gas = gas.checked_add(dcl_gate_gas * TGAS).unwrap_or_else(|| fail("E_GAS"));
        }
        let mut u1_gas = 0;
        // v1.7 (C70-42 slice B, B2): a device route settles in one callback, as a swap does, so it carries U1 too (a
        // Chain's and an IntentsSwap's settle budgets stay as they are: their refund goes to `uw`). Must run AFTER
        // mandatory `unwrap_out` and `dcl_gate_gas` so optional `U1_GAS` never triggers `E_GAS`.
        if wrapped > 0
            && matches!(route, None | Some((Op::Route(_), _)))
            && gas
                .checked_add(unwrap::U1_GAS)
                .and_then(|g| g.checked_add(pq_cosig_extra))
                .is_some_and(|g| check_gas(n_ops, g, env::prepaid_gas().as_gas()).is_ok())
        {
            u1_gas = unwrap::U1_GAS;
            gas += u1_gas;
        }
        if measure {
            if wrapped_in > 0 {
                fail(chain::E_Q_BUSY);
            }
            chain::lock(unwrap::K_MEASURE, client_order_id);
        }
        // v1.7 (C70-40): both fees (ours + the builder's) by the same rules from here on
        let fee = ok(add(fee, bfee));
        spend = ok(add(spend, fee));
        // A buy's fee is paid later (on success) from this account's NEAR, so it must be
        // affordable now. v1.6.1: a sell's fee (counted 0: the NEAR leg is the output) comes out
        // of its proceeds at the settle, so it is not part of the up-front native outflow.
        let sell_fee = swap.map_or(0, |s| if s.1 == 0 { fee } else { 0 });
        native_out = ok(add(native_out, fee - sell_fee));
        // 5
        let day_start = {
            ok(check_caps(&mut self.day, &self.caps, now, spend, max_in));
            self.day.start_ns
        };
        // 6
        ok(check_gas(n_ops, gas.saturating_add(pq_cosig_extra), env::prepaid_gas().as_gas()));
        // F1, v1.7 (A-02): the bounded sweep. W20 (CTO 25 Nov 13:38Z): here, once the ops' gas is known, and only on gas
        // beyond it, the fee hop's (a sell with a fee may take it below) and GAS_OVERHEAD, this execute's own budget: an
        // exact attach closes none. A new route's room is the op's own: those `room` closes may take the overhead's
        // upper half (GAS_OVERHEAD is 2x the dearest measured execute, policy.rs: this whole receipt's own burn, what it
        // burnt so far included, fits the lower half), never the ops' gas; short of it the op is refused as at a full
        // index. Before the reserve read below, as before (a paid close leaves `free` as it was: its fee leaves
        // `liquid` and `escrow_total` alike)
        let ops_gas = gas + if sell_fee > 0 { GAS_FEE_HOP * TGAS } else { 0 };
        if sweeps || room > 0 {
            let rest = (GAS_OVERHEAD / 2).saturating_sub(env::used_gas().as_gas());
            self.sweep_room(
                ops_gas.saturating_add(GAS_OVERHEAD).saturating_add(pq_cosig_extra),
                room,
                (ops_gas + rest).saturating_add(pq_cosig_extra),
            );
        }
        if room > 0 && !self.listing_ok() {
            fail("E_ROUTES_FULL");
        }
        // v1.2.1: all attached gas is charged to the daily cap (bounds gas-burn drains).
        // A1-F1: charge the WHOLE prepaid gas of this receipt: it upper-bounds everything the tx
        // can make any receipt burn (every call below gets exactly its declared gas, weight 0).
        // v1.7 (WP10, plan §5.12): a fire signed by a gas key (`ag`) costs the account no gas (the
        // key pays it, step 0 fact 2): nothing is charged to the daily cap
        let gas_key_fire = relayer_fire && automation::gas_lanes(&env::signer_account_pk()).is_some();
        let gas_spend = if gas_key_fire {
            self.charge_gas(0);
            0
        } else {
            self.charge_gas(env::prepaid_gas().as_gas())
        };
        // v1.7 (C70-64, plan §5.12 "logged in the event"): the `execute` event logs the gas this receipt
        // attached as the day cap prices it (what `charge_gas` charges a plain key's fire), a gas key's
        // fire too, though it charges none of it; every charge below reads `gas_spend`
        let gas_logged = u128::from(env::prepaid_gas().as_gas()).saturating_mul(GAS_PRICE_BOUND);
        // v1.4.9 (UNR-A-10): an automation-key fire (assert_self: signer == self, so this is the
        // signing key) passes its gas charge to the callback, which returns it on a reopen.
        let relayer_gas = (order.is_some() && is_relayer(&env::signer_account_pk())).then_some(gas_spend);
        // v1.4.7: a relayer BUY charges its whole spend (wNEAR/NEAR input + storage + max fee) and
        // its gas bound to the weekly relayer allowance (at least allowance / 20 per fire, C1-L3).
        // A provable refund later returns the part that came back (input + fee); storage, gas and
        // (v1.4.8, RA7-1) the floor stay charged. v1.4.8: only with an owner-set allowance
        // (`relayer_buy` is set only then, by execute_order in this same receipt). v1.7 (weekly-t2t):
        // a token -> token fire too: its spend is its output deposits (its input is no NEAR, its
        // counted part and fee 0), so it is charged deposits + gas, at least the floor, and a
        // provable refund gives back what a buy's would beyond that kept part: nothing.
        if let Some((_, _, rw, true)) = order.as_mut() {
            if let Some(allowance) = relayer_allowance() {
                let (counted, max_fee) = swap.map_or((0, 0), |s| (s.1, fee));
                let floor = allowance / MAX_RELAYER_FIRES_PER_WEEK;
                let charge = spend.saturating_add(gas_spend).max(floor);
                let kept = spend.saturating_sub(counted.saturating_add(max_fee)).saturating_add(gas_spend);
                let mut w = relayer_week_state();
                roll_week(&mut w, now);
                match w.spent_yocto.checked_add(charge) {
                    Some(x) if x <= allowance => w.spent_yocto = x,
                    _ => fail("E_RELAYER_WEEKLY"),
                }
                save_relayer_week(&w);
                *rw = Some((w.start_ns, charge.saturating_sub(kept.max(floor))));
            }
        }
        // v1.7 (C70-42 B5, CTO Ruling 4): a route's Held storage is staked before liquid NEAR is read, so the door
        // below admits only with RESERVE left after the stake, and a later tx's prepaid gas can never take it
        if route_held > 0 && !stake::take(client_order_id, route_held) {
            fail("E_ROUTE_EXISTS");
        }
        // v1.6: escrowed route fees stay liquid (routing C.2.2)
        let free = free_liquid();
        if unwrap_only {
            // v1.6.1 (R4): below RESERVE the account can still turn its wNEAR back into NEAR
            // (escrowed fees are still never touched)
            if free < native_out {
                fail("E_RESERVE");
            }
        } else {
            ok(check_reserve(free, native_out));
        }
        // v1.7 (WP1): the fire record as this fire leaves it
        if let Some((id, rf, _)) = fire.as_ref() {
            rf.save(*id);
        }
        // v1.6.1: where the account's NEAR can't pay a sell's fee now (1.6.0 refused this sell
        // with E_RESERVE), the settle collects the fee from the proceeds after they land
        // (`fee_hop`, see finish_settle). It needs GAS_FEE_HOP more on the settle callback.
        // v1.7 (plan D1, C70-21): without that room in this execute's gas the sell is refused
        // E_GAS (1.6.1 let it through and the settle logged fee_skipped no_hop: a fee bypass for
        // any signer that leaves the hop gas out). A Shards sell and a native curve payout settle
        // on NEAR that already arrived; a tax-gated fire is never a sell to NEAR.
        let fee_hop = sell_fee > 0
            && shards_sell.is_none()
            && tax_gate.is_none()
            && curve.as_ref().is_none_or(|p| p.settle.fee_hop_ok())
            && check_reserve(free, native_out.saturating_add(sell_fee)).is_err();
        if fee_hop
            && check_gas(
                n_ops,
                gas.saturating_add(GAS_FEE_HOP * TGAS).saturating_add(pq_cosig_extra),
                env::prepaid_gas().as_gas(),
            )
            .is_err()
        {
            fail("E_GAS");
        }
        let hop = if fee_hop { GAS_FEE_HOP } else { 0 };
        // `fee_hop` says what the proceeds are paid in: the hop unwraps wNEAR only for a sell that
        // pays wNEAR (FeeHop::Wnear), never the wNEAR this account already held (a pending 24/7
        // buy may be funded from it)
        // 7: one promise per receiver, all independent; only the swap gets a callback.
        let mut batches: Vec<(AccountId, near_sdk::PromiseIndex)> = Vec::with_capacity(4);
        let mut last_idx = None;
        for (i, op) in ops.into_iter().enumerate() {
            // v1.7 (WP1, MS6): a side deposit the fire dropped
            if skip_ops.contains(&i) {
                continue;
            }
            let (rcv, method, args, deposit, g, swap_w) = match op {
                Op::NearDeposit { amount } => {
                    (self.wrap.clone(), "near_deposit", b"{}".to_vec(), amount.0, GAS_NEAR_DEPOSIT * TGAS, 0)
                }
                Op::NearWithdraw { amount } => (
                    self.wrap.clone(),
                    "near_withdraw",
                    format!("{{\"amount\":\"{}\"}}", amount.0).into_bytes(),
                    1,
                    GAS_NEAR_WITHDRAW * TGAS,
                    0,
                ),
                Op::StorageDeposit { token, amount } => (
                    token,
                    "storage_deposit",
                    format!("{{\"account_id\":\"{}\",\"registration_only\":true}}", me).into_bytes(),
                    amount.0,
                    GAS_STORAGE_DEPOSIT * TGAS,
                    0,
                ),
                Op::FtTransferCall { token, receiver_id, amount, msg, gas } => (
                    token,
                    "ft_transfer_call",
                    format!(
                        "{{\"receiver_id\":\"{}\",\"amount\":\"{}\",\"msg\":{}}}",
                        receiver_id,
                        amount.0,
                        jstr(&msg)
                    )
                    .into_bytes(),
                    1,
                    gas.0,
                    1,
                ),
                Op::PlachRegisterAssets { dex, asset_ids } => {
                    let ids: Vec<String> = asset_ids.iter().map(|a| jstr(a)).collect();
                    (
                        dex,
                        "register_assets",
                        format!("{{\"asset_ids\":[{}]}}", ids.join(",")).into_bytes(),
                        1,
                        GAS_REGISTER_ASSETS * TGAS,
                        0,
                    )
                }
                // refused at validation (DCL240-1)
                Op::DexStorageDeposit { .. } => fail("E_BAD_OP"),
                Op::DexWithdraw { dex, token, amount } => {
                    let a = amount.map_or(String::new(), |a| format!(",\"amount\":\"{}\"", a.0));
                    let args = format!("{{\"token_id\":\"{}\"{}}}", token, a).into_bytes();
                    if kind_in(recover, &dex) == Some(DexKind::RheaClassic) {
                        (dex, "claim_lostfound", args, 1, GAS_DCL_WITHDRAW * TGAS, 0)
                    } else {
                        (dex, "withdraw_asset", args, 0, GAS_DCL_WITHDRAW * TGAS, 0)
                    }
                }
                Op::PlachWithdraw { dex, asset_id, amount } => {
                    let amt = match amount {
                        None => "{\"Full\":{\"at_least\":null}}".to_string(),
                        Some(a) => format!("{{\"Exact\":\"{}\"}}", a.0),
                    };
                    (
                        dex,
                        "withdraw",
                        format!("{{\"asset_id\":{},\"amount\":{}}}", jstr(&asset_id), amt).into_bytes(),
                        1,
                        GAS_PLACH_WITHDRAW * TGAS,
                        0,
                    )
                }
                // v1.5: every field below is ours (no caller-supplied msg or recipient)
                Op::ShardsBuy { token, amount, min_out, gas, pay } => {
                    let m = format!(
                        "{{\"v\":1,\"action\":\"buy\",\"order_id\":{},\"min_amount_out\":\"{}\",\"max_total_fee_bps\":{},\"deadline_ns\":\"{}\"}}",
                        jstr(client_order_id),
                        min_out.0,
                        SHARDS_MAX_TOTAL_FEE_BPS,
                        shards_deadline(now)
                    );
                    (
                        pay.unwrap_or_else(|| self.wrap.clone()),
                        "ft_transfer_call",
                        format!(
                            "{{\"receiver_id\":\"{}\",\"amount\":\"{}\",\"msg\":{}}}",
                            token,
                            amount.0,
                            jstr(&m)
                        )
                        .into_bytes(),
                        1,
                        gas.0,
                        1,
                    )
                }
                Op::ShardsSell { token, amount, min_out, gas } => (
                    token,
                    "sell_exact_in",
                    format!(
                        "{{\"amount\":\"{}\",\"min_amount_out\":\"{}\",\"max_total_fee_bps\":{},\"deadline_ns\":\"{}\"}}",
                        amount.0,
                        min_out.0,
                        SHARDS_MAX_TOTAL_FEE_BPS,
                        shards_deadline(now)
                    )
                    .into_bytes(),
                    1,
                    gas.0,
                    1,
                ),
                Op::ShardsWithdrawQuote { token } => {
                    (token, "withdraw_quote", b"{}".to_vec(), 1, GAS_SHARDS_WITHDRAW * TGAS, 0)
                }
                // v1.6: the calls planned (and checked) in step 4, in order, one receiver
                Op::CurveBuy(_) | Op::CurveSell(_) => {
                    let p = curve.as_ref().unwrap_or_else(|| fail("E_BAD_OP"));
                    for c in &p.calls {
                        let idx = batch_for(&mut batches, c.receiver.clone());
                        env::promise_batch_action_function_call_weight(
                            idx,
                            c.method,
                            c.args.as_bytes(),
                            NearToken::from_yoctonear(c.deposit),
                            Gas::from_gas(c.gas),
                            GasWeight(0),
                        );
                        last_idx = Some(idx);
                    }
                    continue;
                }
                // v1.6: dispatched after this loop with the settle args
                Op::Chain(_) | Op::IntentsSwap(_) | Op::IntentsPull(_) | Op::Route(_) => continue,
                Op::CancelAutoUpgrade {} => {
                    upgrade::veto("device");
                    continue;
                }
                // refused in step 4
                Op::VetoConfig { .. }
                | Op::SetFollow { .. }
                | Op::DisableVenue { .. }
                | Op::PauseAutomation {}
                | Op::RotateAutomation { .. }
                | Op::ResumeAutomation {}
                | Op::UpdateOrder(_)
                | Op::IntentsConvert { .. } => continue,
                // v1.7 (WP6, P-01): no `registration_only` (Plach keeps the whole deposit)
                Op::VenueStorageDeposit { venue, amount } => (
                    venue,
                    "storage_deposit",
                    format!("{{\"account_id\":\"{me}\"}}").into_bytes(),
                    amount.0,
                    GAS_STORAGE_DEPOSIT * TGAS,
                    0,
                ),
                Op::CurveClaim(cl) => {
                    let vctx = venues::Ctx {
                        me: &me,
                        wrap: &self.wrap,
                        fee_bps,
                        now_ns: now,
                        order_min_out: None,
                        table: recover,
                    };
                    let (c, _) = ok(venues::plan_claim(recover, &cl, &vctx));
                    (c.receiver, c.method, c.args.into_bytes(), c.deposit, c.gas, 0)
                }
                // `msg` was fully parsed by serde (no trailing input), so splicing it is exact.
                Op::PlachDepositNear { dex, amount, msg, gas } => (
                    dex,
                    "deposit_near",
                    format!("{{\"operations\":{}}}", msg).into_bytes(),
                    amount.0,
                    gas.0,
                    1,
                ),
            };
            // v1.6 (taxed tokens) or C70-85/86 (DCL output storage view): defer the swap call when gated.
            if swap_w == 1 && !dcl_out.is_empty() {
                dcl_ft = Some(venues::tax::GatedCall {
                    receiver: rcv,
                    method: method.to_string(),
                    args: String::from_utf8(args).unwrap_or_else(|_| fail("E_JSON")),
                    deposit: U128(deposit),
                    gas: U64(g),
                });
                continue;
            }
            if let (1, Some(gt)) = (swap_w, tax_gate.as_ref()) {
                let after = batches.iter().find(|(a, _)| a == &rcv).map(|(_, i)| *i);
                last_idx = Some(venues::tax::schedule_view(gt, after));
                gated = Some(venues::tax::GatedCall {
                    receiver: rcv,
                    method: method.to_string(),
                    args: String::from_utf8(args).unwrap_or_else(|_| fail("E_JSON")),
                    deposit: U128(deposit),
                    gas: U64(g),
                });
                continue;
            }
            let idx = batch_for(&mut batches, rcv);
            env::promise_batch_action_function_call_weight(
                idx,
                method,
                &args,
                NearToken::from_yoctonear(deposit),
                Gas::from_gas(g),
                GasWeight(0), // A1-F1: no leftover-gas distribution
            );
            last_idx = Some(idx);
        }
        // v1.7 (WP6, P-01): each top-up's report after its venue's whole batch
        for t in &top_ups {
            let b = batches.iter().find(|(a, _)| a == &t.venue).map(|(_, i)| *i);
            venue_storage::then_report(t, b.unwrap_or_else(|| fail("E_BAD_OP")), day_start);
        }
        if let (Some((amount, counted, f, _)), true) =
            (swap, last_idx.is_some() || route.is_some() || dcl_ft.is_some())
        {
            // v1.6 (R2-09): a settle is in flight; the permissionless auto-upgrade waits for it. C70-58: until
            // it runs (`settle_fee`), its window the fallback; a Nearrr buy's is its output lock's TTL
            let nearrr = curve.as_ref().is_some_and(|p| matches!(p.settle, venues::Settle::NearrrTax { .. }));
            let mark = upgrade::mark_in_flight(if nearrr {
                chain::LOCK_TTL_BLOCKS
            } else {
                upgrade::SETTLE_WINDOW_BLOCKS
            });
            // v1.7 (WP5 5e): `fee_bps` = this dispatch's effective fee, frozen for the settles that
            // charge on a measured output (plan §3.5 `fee`; a 1.6.0 receipt has none: STATE's fee)
            let chain_order = matches!(route, Some((Op::Chain(_) | Op::Route(_), _)));
            let settle = format!(
                    "{{\"client_order_id\":{},\"amount\":\"{}\",\"counted\":\"{}\",\"fee\":\"{}\",\"day_start\":\"{}\",\"proof\":\"{}\",\"mark\":\"{mark}\",\"fee_bps\":{fee_bps}{}{}}}",
                    jstr(client_order_id),
                    amount,
                    counted,
                    f,
                    day_start,
                    proof.as_str(),
                    order.as_ref().map_or(String::new(), |(id, _, rw, _)| {
                        let r = rw.map_or(String::new(), |(w, c)| {
                            format!(",\"relayer_week\":\"{w}\",\"relayer_counted\":\"{c}\"")
                        });
                        let g = relayer_gas.map_or(String::new(), |g| format!(",\"relayer_gas\":\"{g}\""));
                        // v1.7 (WP1): a relayer trade call that sent native NEAR outside wrap.near
                        // (§5.14 design 10); ORDER_REDUCE off at this fire (O-03 then consumes, 1.6.0)
                        let n = if relayer_fire && native_trade { ",\"native_trade\":true" } else { "" };
                        let nr = if dsp().feature(platform::model::F_ORDER_REDUCE) { "" } else { ",\"no_reduce\":true" };
                        // v1.7 (C70-83 / UNR-D-09): canonical C70-83 dust floor independent of dummy prep
                        // ops and caller-selected swap gas.
                        let fg = fires::canonical_fire_gas(chain_order, ord_wrap_in);
                        format!(",\"order_id\":\"{id}\",\"fire_gas\":\"{fg}\"{r}{g}{n}{nr}")
                    }),
                    match (fee_hop, pays_wnear) {
                        (true, true) => ",\"fee_hop\":\"Wnear\"",
                        (true, false) => ",\"fee_hop\":\"Native\"",
                        _ => "",
                    }
            );
            // v1.7 (C70-40): the builder's charge rides in the settle args (absent: none, a 1.6.0 receipt)
            let settle = chain::exec::with_field(settle, "builder", bsettle.as_ref());
            // v1.7 (C70-35): a wNEAR-paid sell's credit, written by its venue's payout callback
            let settle = chain::exec::with_field(settle, "unwrap_out", unwrap_out.then_some(&U128(0)));
            // v1.7 (UNR-D-12): preserve measured credit with `F_AUTO_UNWRAP` off by keeping proceeds wrapped.
            let settle = chain::exec::with_field(
                settle,
                "auto_unwrap",
                (unwrap_out && !auto_unwrap).then_some(&false),
            );
            // v1.7 (C70-42 slice B, B4; CTO Q6): a route's settle, whose fee hop tests the route's measured credit
            let settle = chain::exec::with_field(
                settle,
                "route",
                matches!(route, Some((Op::Route(_), _))).then_some(&true),
            );
            // v1.7 (WP6, W-01): what the settle may unwrap (unwrap.rs)
            let settle = match (wrapped, wrap_separate) {
                (0, _) => settle,
                (w, sep) => chain::exec::with_field(
                    chain::exec::with_field(settle, "wrapped", Some(&U128(w))),
                    "wrap_separate",
                    sep.then_some(&true),
                ),
            };
            // C70-85 / UNR-D-18: DCL non-wrap relayer fire with < MAX_STORAGE_DEPOSIT gates on
            // `out.storage_balance_of(me)` before scheduling the DCL swap or Chain.
            let routed = if !dcl_out.is_empty() {
                let dcl_gate = match route.take() {
                    Some((Op::Chain(c), _)) => {
                        let e = self.route_env(&me, now, fee_bps, allow);
                        let start_gas = self.budgets(&e, &c, bgas).0;
                        let (p_gas, p_native, out_tokens) =
                            dcl_chain.take().unwrap_or_else(|| (0, 1, vec![c.q.clone()]));
                        let gate_gas = GAS_CALLBACK * TGAS
                            + p_gas
                            + (hop + bgas + unwrap_cb) * TGAS
                            + u1_gas
                            + tax_gate.as_ref().map_or(0, |gt| venues::tax::gate_extra(gt) * TGAS)
                            + 2 * GAS_PER_ACTION * TGAS;
                        (
                            DclGate::Chain {
                                chain: c,
                                settle: settle.clone(),
                                tax_gate: tax_gate.clone(),
                                start_gas: U64(start_gas),
                                venues: chain_venues,
                                skip: skip_storage.clone(),
                                native_out: U128(p_native),
                                out_tokens,
                            },
                            gate_gas,
                        )
                    }
                    Some((Op::Route(r), _)) => {
                        let (r_gas, r_native) = route_dcl_info.take().unwrap_or_else(|| fail("E_STATE"));
                        let tail_gas = (hop + bgas + unwrap_cb) * TGAS
                            + u1_gas
                            + if measure { unwrap::MEASURE_TGAS * TGAS } else { 0 };
                        let dispatch_gas = r_gas + tail_gas;
                        let gate_gas = GAS_CALLBACK * TGAS
                            + dispatch_gas
                            + tax_gate.as_ref().map_or(0, |gt| venues::tax::gate_extra(gt) * TGAS)
                            + 2 * GAS_PER_ACTION * TGAS;
                        let u1_tail = u1_gas + if measure { unwrap::MEASURE_CB_TGAS * TGAS } else { 0 };
                        (
                            DclGate::Route {
                                route: r,
                                settle: settle.clone(),
                                tax_gate: tax_gate.clone(),
                                extra_dexes: std::mem::take(&mut route_extra_dexes),
                                dispatch_gas: U64(dispatch_gas),
                                venues: chain_venues,
                                skip: skip_storage.clone(),
                                native_out: U128(r_native),
                                base: U128(swap.map_or(0, |s| s.3)),
                                u1_tail: U64(u1_tail),
                                lg: std::mem::take(&mut route_lg),
                                rates: std::mem::take(&mut route_rates),
                                rebases: route_rebases,
                                l0_dexes: std::mem::take(&mut route_l0_dexes),
                            },
                            gate_gas,
                        )
                    }
                    None => {
                        let call = dcl_ft.take().unwrap_or_else(|| fail("E_BAD_OP"));
                        let tail_gas = (hop + bgas + unwrap_cb) * TGAS + u1_gas;
                        let inner_gas = match tax_gate.as_ref() {
                            Some(gt) => {
                                let (_, _, cb_tgas) = venues::tax::callback(gt, &call, "{}");
                                gt.view_gas_tgas * TGAS + cb_tgas * TGAS + tail_gas
                            }
                            None => call.gas.0 + GAS_CALLBACK * TGAS + tail_gas,
                        };
                        let gate_gas = (GAS_CALLBACK + 2 * GAS_PER_ACTION) * TGAS + inner_gas;
                        (
                            DclGate::Ft {
                                call,
                                dex: dcl_ft_dex.take().unwrap_or_else(|| fail("E_BAD_OP")),
                                tax_gate: tax_gate.clone(),
                                settle: settle.clone(),
                                tail_gas: U64(tail_gas),
                                out_token: ord_token_out,
                            },
                            gate_gas,
                        )
                    }
                    Some(_) => fail("E_BAD_OP"),
                };
                let n_checks = dcl_out.len() as u64;
                let pre = match batches.as_slice() {
                    [] => None,
                    [(_, one)] => Some(*one),
                    many => {
                        let ps: Vec<_> = many.iter().map(|(_, p)| *p).collect();
                        Some(env::promise_and(&ps))
                    }
                };
                let vs: Vec<near_sdk::PromiseIndex> = dcl_out
                    .into_iter()
                    .map(|t| {
                        let view_args = format!("{{\"account_id\":\"{me}\"}}").into_bytes();
                        match pre {
                            Some(prev) => env::promise_then(
                                prev,
                                t,
                                "storage_balance_of",
                                &view_args,
                                NearToken::from_yoctonear(0),
                                Gas::from_tgas(GAS_VIEW),
                            ),
                            None => env::promise_create(
                                t,
                                "storage_balance_of",
                                &view_args,
                                NearToken::from_yoctonear(0),
                                Gas::from_tgas(GAS_VIEW),
                            ),
                        }
                    })
                    .collect();
                let after = match vs.as_slice() {
                    [one] => *one,
                    many => env::promise_and(many),
                };
                let args =
                    near_sdk::borsh::to_vec(&(n_checks, dcl_gate.0)).unwrap_or_else(|_| fail("E_STATE"));
                env::promise_then(
                    after,
                    me.clone(),
                    "on_dcl_storage_checked",
                    &args,
                    NearToken::from_yoctonear(0),
                    Gas::from_gas(dcl_gate.1),
                );
                true
            } else {
                // v1.6: a route runs its own promise chain and settles itself
                match route.take() {
                    Some((Op::Chain(c), _)) => {
                        // v1.6 (taxed tokens): a gated Chain fire starts after the output's tax view
                        match tax_gate.as_ref() {
                            Some(gt) => {
                                let e = self.route_env(&me, now, fee_bps, allow);
                                // v1.7 (C70-40): a gated fire is never a sell to NEAR (no fee hop); the
                                // builder's transfer rides on on_chain_settled as dispatch_chain's hop_tgas
                                let start = self.budgets(&e, &c, bgas).0;
                                venues::tax::gate_chain(
                                    gt,
                                    *c,
                                    start,
                                    &settle,
                                    client_order_id,
                                    &chain_venues,
                                    &skip_storage,
                                )
                            }
                            None => self.dispatch_chain(
                                *c,
                                &settle,
                                client_order_id,
                                Some(chain_venues),
                                skip_storage.clone(),
                            ),
                        }
                        true
                    }
                    Some((Op::Route(r), _)) => {
                        let base = swap.map_or(0, |s| s.3);
                        let u1_tail = u1_gas + if measure { unwrap::MEASURE_CB_TGAS * TGAS } else { 0 };
                        let lg = std::mem::take(&mut route_lg);
                        let rates = std::mem::take(&mut route_rates);
                        match tax_gate.as_ref() {
                            Some(gt) => {
                                let dispatch_gas = route_total_gas
                                    + (hop + bgas + unwrap_cb) * TGAS
                                    + u1_gas
                                    + if measure { unwrap::MEASURE_TGAS * TGAS } else { 0 };
                                venues::tax::gate_route(
                                    &venues::tax::RouteGateArgs {
                                        settle: settle.clone(),
                                        gate: gt.clone(),
                                        extra_dexes: std::mem::take(&mut route_extra_dexes),
                                        route: *r,
                                        rid: client_order_id.to_string(),
                                        venues: chain_venues,
                                        skip: skip_storage.clone(),
                                        base: U128(base),
                                        u1_tail: U64(u1_tail),
                                        lg,
                                        rates,
                                        rebases: route_rebases,
                                        l0_dexes: std::mem::take(&mut route_l0_dexes),
                                    },
                                    dispatch_gas,
                                );
                            }
                            None => self.dispatch_route(
                                *r,
                                &settle,
                                client_order_id,
                                chain_venues,
                                skip_storage.clone(),
                                (base, u1_tail, lg, rates, route_rebases),
                            ),
                        }
                        true
                    }
                    Some((Op::IntentsSwap(s), Some(ip))) => {
                        // v1.6: what this execute counted, released if the route is proven refunded
                        save_route_spend(client_order_id, day_start, ip.quote.amount, ip.fee);
                        self.dispatch_intents(s, ip, &settle, client_order_id);
                        true
                    }
                    Some(_) => fail("E_BAD_OP"),
                    None => false,
                }
            };
            // v1.5: a Shards sell settles in two steps (credit -> payout to self -> settle)
            let (method, args, g) = match shards_sell {
                Some(t) => (
                    "on_shards_sold",
                    format!("{{\"token\":\"{}\",\"settle\":{}}}", t, jstr(&settle)),
                    GAS_SHARDS_SOLD_CB,
                ),
                // v1.6: payable curve buys / direct curve sells settle on measured deltas
                None => {
                    match (curve.as_ref().filter(|p| p.settle.measured()), tax_gate.as_ref(), gated.as_ref())
                    {
                        (Some(p), _, _) => venues::settle::callback_at(
                            p.settle,
                            &settle,
                            liquid_balance(),
                            p.fee_cap,
                            curve_entry.as_ref(),
                        ),
                        (None, Some(gt), Some(call)) => venues::tax::callback(gt, call, &settle),
                        _ => ("on_swap_settled", settle, GAS_CALLBACK),
                    }
                }
            };
            if !routed {
                let mut after = last_idx.unwrap_or_else(|| fail("E_BAD_OP"));
                // v1.7 (C70-35): a RevShare sell's wNEAR before its credit, read beside the sell (wrap.near runs it at
                // the next block; the pad's `ft_transfer` is created there, a block later); the settle reads it as its
                // second result
                if measure {
                    let v = env::promise_create(
                        self.wrap.clone(),
                        "ft_balance_of",
                        format!("{{\"account_id\":\"{me}\"}}").as_bytes(),
                        NearToken::from_yoctonear(0),
                        Gas::from_gas(unwrap::GAS_BALANCE_VIEW),
                    );
                    after = env::promise_and(&[after, v]);
                }
                env::promise_then(
                    after,
                    me,
                    method,
                    args.as_bytes(),
                    NearToken::from_yoctonear(0),
                    // v1.6.1: + the fee hop's gas, passed down to the callback that settles
                    // v1.7 (C70-40): + the builder's transfer. v1.7 (C70-35): + a wNEAR-paid sell's unwrap (and measure)
                    Gas::from_gas((g + hop + bgas + unwrap_cb) * TGAS + u1_gas),
                );
            }
        }
        // 8 (`fee` = maximum; charged in on_swap_settled only if the swap used its input). v1.7 (C70-40):
        // `fee` stays ours; a builder's maximum is `builder_fee` (both are in `spend`)
        let b = bsettle
            .as_ref()
            .map_or(String::new(), |b| format!(",\"builder\":\"{}\",\"builder_fee\":\"{bfee}\"", b.b));
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"execute\",\"data\":{{\"client_order_id\":{},\"spend\":\"{}\",\"fee\":\"{}\",\"gas_spend\":\"{}\"{b}}}}}",
            jstr(client_order_id),
            spend,
            fee - bfee,
            gas_logged
        ));
        fire.map(|(_, _, n)| n)
    }
}

#[near]
impl TradingAccount {
    /// v1.1: runs after the swap promise. `used` = what ft_transfer_call reports as used
    /// (0 on failure / full refund); deposit_near: success = all used, failure = 0.
    /// Fee is charged pro-rata on `used`; the unused spend is returned to the daily window.
    /// v1.4.3 (ORDER-001): `proof` names the swap kind. `plach_near` (deposit_near): its only
    /// refund is the runtime revert of a failed receipt, so any non-Failed result is fully used
    /// (a returned "0" is not a refund). `wrap`: wrap.near's resolve is trusted, so 0 used
    /// reopens an order. `token` (any other token_in): only Failed reopens.
    /// v1.7 (WP1): `native_trade`, `no_reduce` as `SettleArgs` (absent in a 1.6.0 receipt).
    #[private]
    #[allow(clippy::too_many_arguments)]
    pub fn on_swap_settled(
        &mut self,
        client_order_id: String,
        amount: U128,
        counted: U128,
        fee: U128,
        day_start: U64,
        order_id: Option<U64>,
        relayer_week: Option<U64>,
        relayer_counted: Option<U128>,
        proof: Option<String>,
        relayer_gas: Option<U128>,
        native_trade: Option<bool>,
        no_reduce: Option<bool>,
        wrapped: Option<U128>,
        wrap_separate: Option<bool>,
        fee_hop: Option<FeeHop>,
        fire_gas: Option<U64>,
        mark: Option<U64>,
        builder: Option<builder::SettleBuilder>,
    ) {
        let failed = matches!(env::promise_result_checked(0, 0), Err(PromiseError::Failed)); // TooLong = success
        let plach_near = proof.as_deref() == Some(SwapProof::PlachNear.as_str());
        let used = match env::promise_result_checked(0, 128) {
            Err(PromiseError::Failed) => 0,
            Err(_) => amount.0,
            Ok(_) if plach_near => amount.0,
            Ok(b) if b.is_empty() => amount.0,
            // unparseable success => treat as fully used (never under-count spend)
            Ok(b) => serde_json::from_slice::<U128>(&b).map_or(amount.0, |u| u.0.min(amount.0)),
        };
        let charged = mul_div(fee.0, used, amount.0);
        // v1.7 (C70-40): the builder's, pro rata on what was used, as ours
        let bc = builder::charge(builder.as_ref(), |_, reserved| mul_div(reserved, used, amount.0));
        let a = SettleArgs {
            client_order_id,
            amount,
            counted,
            fee,
            day_start,
            order_id,
            relayer_week,
            relayer_counted,
            proof,
            relayer_gas,
            fee_bps: None,
            native_trade,
            no_reduce,
            wrapped,
            wrap_separate,
            fee_hop,
            fire_gas,
            mark,
            builder,
            // C70-35: a wNEAR-paid sell settles in its venue's callbacks, never here
            unwrap_out: None,
            route: None,
            auto_unwrap: None,
        };
        self.finish_settle(a, failed, used, charged, bc);
    }
}

#[near]
impl TradingAccount {
    /// DCL output registration gate (`C70-85` / `UNR-D-18`): runs after `out.storage_balance_of(me)`
    /// views for relayer DCL fires whose supplied `StorageDeposit` was below `MAX_STORAGE_DEPOSIT`.
    #[private]
    pub fn on_dcl_storage_checked(
        &mut self,
        #[serializer(borsh)] n_checks: u64,
        #[serializer(borsh)] gate: DclGate,
    ) {
        let registered = (0..n_checks).all(|i| is_storage_registered(env::promise_result_checked(i, 512)));
        let parse_settle = |s: &str| -> SettleArgs {
            serde_json::from_slice(s.as_bytes()).unwrap_or_else(|_| fail("E_JSON"))
        };
        let settle_fail = |this: &mut Self, s: &str| {
            let sa = parse_settle(s);
            if sa.unwrap_out.is_some() {
                chain::unlock(unwrap::K_MEASURE, &sa.client_order_id);
            }
            this.finish_settle(sa, true, 0, 0, 0);
        };
        if !registered {
            match &gate {
                DclGate::Ft { settle, .. } | DclGate::Chain { settle, .. } => settle_fail(self, settle),
                DclGate::Route { settle, route, .. } => {
                    let sa = parse_settle(settle);
                    if !chain::route::mids_of(route).is_empty() {
                        stake::release(&sa.client_order_id);
                    }
                    settle_fail(self, settle);
                }
            }
            return;
        }
        match gate {
            DclGate::Ft { call, dex, tax_gate, settle, tail_gas, out_token } => {
                let sa = parse_settle(&settle);
                let busy = chain::busy(call.receiver.as_str())
                    || out_token.as_ref().is_some_and(|t| chain::busy(t.as_str()));
                let liquid_ok = free_liquid() >= call.deposit.0.max(1)
                    && (call.deposit.0 <= 1 || check_reserve(free_liquid(), call.deposit.0).is_ok());
                if busy || !liquid_ok {
                    settle_fail(self, &settle);
                    return;
                }
                if let Some(gt) = tax_gate {
                    let v = venues::tax::schedule_view(&gt, None);
                    let (m, args, g) = venues::tax::callback(&gt, &call, &settle);
                    env::promise_then(
                        v,
                        env::current_account_id(),
                        m,
                        args.as_bytes(),
                        NearToken::from_yoctonear(0),
                        Gas::from_gas(g * TGAS + tail_gas.0),
                    );
                } else {
                    if !self.send_ok(&sa.client_order_id, &[dex.as_str()], "on_dcl_storage_checked") {
                        settle_fail(self, &settle);
                        return;
                    }
                    let p = env::promise_create(
                        call.receiver,
                        &call.method,
                        call.args.as_bytes(),
                        NearToken::from_yoctonear(call.deposit.0),
                        Gas::from_gas(call.gas.0),
                    );
                    env::promise_then(
                        p,
                        env::current_account_id(),
                        "on_swap_settled",
                        settle.as_bytes(),
                        NearToken::from_yoctonear(0),
                        Gas::from_gas(GAS_CALLBACK * TGAS + tail_gas.0),
                    );
                }
            }
            DclGate::Chain { chain, settle, tax_gate, start_gas, venues, skip, native_out, out_tokens } => {
                let sa = parse_settle(&settle);
                let busy = out_tokens.iter().any(|t| chain::busy(t.as_str()));
                let reserve_ok = (native_out.0 > 1
                    && chain::exec::reserve_ok_at(
                        &sa.client_order_id,
                        "on_dcl_storage_checked",
                        native_out.0,
                    ))
                    || (native_out.0 <= 1 && free_liquid() >= native_out.0.max(1));
                if busy || !reserve_ok {
                    settle_fail(self, &settle);
                    return;
                }
                if let Some(gt) = tax_gate {
                    venues::tax::gate_chain(
                        &gt,
                        *chain,
                        start_gas.0,
                        &settle,
                        &sa.client_order_id,
                        &venues,
                        &skip,
                    );
                } else {
                    let dexes: Vec<&str> = venues.iter().map(|v| v.id.as_str()).collect();
                    let rid = sa.client_order_id.clone();
                    if !self.send_ok(&rid, &dexes, "on_dcl_storage_checked") {
                        settle_fail(self, &settle);
                        return;
                    }
                    self.dispatch_chain_settle(*chain, sa, &rid, Some(venues), skip);
                }
            }
            DclGate::Route {
                route,
                settle,
                tax_gate,
                extra_dexes,
                dispatch_gas,
                venues,
                skip,
                native_out,
                base,
                u1_tail,
                lg,
                rates,
                rebases,
                l0_dexes,
            } => {
                let sa = parse_settle(&settle);
                let busy = (route.token_in != self.wrap && chain::busy(route.token_in.as_str()))
                    || chain::busy(route.token_out.as_str())
                    || chain::route::mids_of(&route).iter().any(|(_, m)| chain::busy(m.token.as_str()));
                let reserve_ok = (native_out.0 > 1
                    && chain::exec::reserve_ok_at(
                        &sa.client_order_id,
                        "on_dcl_storage_checked",
                        native_out.0,
                    ))
                    || (native_out.0 <= 1 && free_liquid() >= native_out.0.max(1));
                if busy || !reserve_ok {
                    if !chain::route::mids_of(&route).is_empty() {
                        stake::release(&sa.client_order_id);
                    }
                    settle_fail(self, &settle);
                    return;
                }
                if let Some(gt) = tax_gate {
                    venues::tax::gate_route(
                        &venues::tax::RouteGateArgs {
                            settle,
                            gate: gt,
                            extra_dexes,
                            route: *route,
                            rid: sa.client_order_id,
                            venues,
                            skip,
                            base,
                            u1_tail,
                            lg,
                            rates,
                            rebases,
                            l0_dexes,
                        },
                        dispatch_gas.0,
                    );
                } else {
                    let l0: Vec<&str> = l0_dexes.iter().map(|s| s.as_str()).collect();
                    let rid = sa.client_order_id.clone();
                    if !self.send_ok(&rid, &l0, "on_dcl_storage_checked") {
                        if !chain::route::mids_of(&route).is_empty() {
                            stake::release(&rid);
                        }
                        settle_fail(self, &settle);
                        return;
                    }
                    self.dispatch_route(
                        *route,
                        &settle,
                        &rid,
                        venues,
                        skip,
                        (base.0, u1_tail.0, lg, rates, rebases),
                    );
                }
            }
        }
    }
}

crate::near_json! {
    /// v1.5: step 2 of a ShardsSell, after `token.sell_exact_in`. Failed = the sell reverted (the
    /// token panics on every refusal: slippage, phase, deadline) -> settled as a failed swap
    /// (no fee, spend back, an order reopens). Success = the returned U128 is the wNEAR credited to
    /// this account inside the token -> `token.withdraw_quote{amount}` (no `recipient_id`: the
    /// token pays its caller, this account, in native NEAR), then `on_shards_settled`. A success
    /// with no readable positive credit settles as used with no fee and no payout (whatever was
    /// credited stays recoverable with a ShardsWithdrawQuote op).
    #[private]
    pub fn on_shards_sold(&mut self, token: AccountId, settle: String) {
        let a: SettleArgs = serde_json::from_slice(settle.as_bytes()).unwrap_or_else(|_| fail("E_JSON"));
        let credit = match env::promise_result_checked(0, 64) {
            Err(PromiseError::Failed) => {
                return self.finish_settle(a, true, 0, 0, 0);
            }
            Ok(b) => serde_json::from_slice::<U128>(&b).map_or(0, |c| c.0),
            Err(_) => 0,
        };
        if credit == 0 {
            let used = a.amount.0;
            return self.finish_settle(a, false, used, 0, 0);
        }
        if free_liquid() < 1 {
            // UNR-E-18: sell_exact_in already succeeded and credited the token; never reopen as failed=true.
            let used = a.amount.0;
            return self.finish_settle(a, false, used, 0, 0);
        }
        // v1.7 (C70-40): + the builder's transfer in on_shards_settled (a Shards sell never hops)
        let cb = GAS_CALLBACK + a.builder_tgas();
        // measured before the payout is scheduled: what arrives by on_shards_settled is on top
        let liquid_before = liquid_balance();
        let me = env::current_account_id();
        let args = serde_json::to_string(&ShardsSettleArgs {
            settle: a,
            credit: U128(credit),
            liquid_before: U128(liquid_before),
        })
        .unwrap_or_else(|_| fail("E_JSON"));
        Promise::new(token)
            .function_call(
                "withdraw_quote",
                format!("{{\"amount\":\"{credit}\"}}").into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_SHARDS_WITHDRAW),
            )
            .then(Promise::new(me).function_call(
                "on_shards_settled",
                args.into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(cb),
            ))
            .detach();
    }

    /// v1.5: step 3 of a ShardsSell. The sell happened (its input is used either way). The fee is
    /// fee_bps of min(credit the token reported, liquid NEAR that actually arrived since
    /// `on_shards_sold`): a token can't raise the fee above what it paid, and a failed payout (the
    /// credit stays in the token, see ShardsWithdrawQuote) pays no fee.
    #[private]
    pub fn on_shards_settled(&mut self, settle: SettleArgs, credit: U128, liquid_before: U128) {
        // v1.5 review: a failed payout (the credit stays in the token) pays no fee, whatever other
        // NEAR arrived in the meantime.
        let (charged, bc) = if matches!(env::promise_result_checked(0, 0), Err(PromiseError::Failed)) {
            (0, 0)
        } else {
            let arrived = liquid_balance().saturating_sub(liquid_before.0);
            let base = credit.0.min(arrived);
            // v1.7 (WP5 5e): the dispatch's fee (a fee record or restriction then), else STATE's.
            // v1.7 (C70-40): the builder's on the same base, at its `f`
            (
                bps(base, settle.bps(self.fee.fee_bps)),
                builder::charge(settle.builder.as_ref(), |f, _| builder::fee_of(base, f)),
            )
        };
        let used = settle.amount.0;
        self.finish_settle(settle, false, used, charged, bc);
    }
}

#[near]
impl TradingAccount {
    /// v1.6.1: step 2 of a fee hop, after `wrap.ft_balance_of(self)`. The sell's fee comes out of
    /// its proceeds: from native NEAR once enough has arrived since the settle (a DEX's native
    /// payout), else, for a sell that pays wNEAR (`FeeHop::Wnear`), unwrapped from that wNEAR
    /// (already here at the settle), else looked at once more two blocks later (a native payout
    /// that lands in this callback's own block: Rhea classic's comes two receipts after the
    /// settle, as this callback does, and which runs first depends on the shards).
    /// `on_sell_fee_final` pays it or skips it (`fee_skipped`, as 1.6.0's settle did). A fee never
    /// takes the account below RESERVE, or below where the settle found it if that was less, and
    /// never comes from escrowed NEAR (`free_liquid`) or from wNEAR a native-payout sell finds here.
    /// v1.7 (C70-40): `bc` = the builder's charge, collected with ours (absent in a 1.6.x receipt: none); the
    /// unwrap takes both.
    #[private]
    pub fn on_sell_fee(
        &mut self,
        #[serializer(borsh)] settle: SettleArgs,
        #[serializer(borsh)] used: U128,
        #[serializer(borsh)] charged: U128,
        #[serializer(borsh)] liquid: U128,
        #[serializer(borsh)] bc: Option<U128>,
    ) {
        let floor = RESERVE.min(liquid.0);
        let bc = bc.map_or(0, |b| b.0);
        let both = charged.0.saturating_add(bc);
        if fee_fits(free_liquid(), both, floor) {
            return self.settle_fee(settle, false, used.0, charged.0, bc, floor, true, false);
        }
        let wnear = match env::promise_result_checked(0, 64) {
            Ok(b) => serde_json::from_slice::<U128>(&b).map_or(0, |x| x.0),
            Err(_) => 0,
        };
        // the sell paid >= its min_out in wNEAR, and the fee is a share of that min_out: the
        // unwrap never takes wNEAR this account held before the sell. v1.7 (C70-42 slice B, B4; CTO Q6): a route's
        // wNEAR leg may underfill beside a native one, so its hop tests the route's measured credit instead
        let credit_ok = settle.route != Some(true) || settle.unwrap_out.is_some_and(|x| x.0 >= both);
        let unwrap = settle.fee_hop == Some(FeeHop::Wnear) && credit_ok;
        let cb = GAS_CALLBACK + settle.tail_tgas();
        let mut settle = settle;
        // the 1 yocto comes back with the NEAR (wrap.near's near_withdraw transfers amount + 1)
        if unwrap && wnear >= both && liquid_balance() >= 1 {
            // v1.7 (C70-35): the fee leaves the sell's credit as NEAR here; the settle unwraps the rest
            settle.unwrap_out = settle.unwrap_out.map(|x| U128(x.0.saturating_sub(both)));
            let args = sell_fee_args(settle, used.0, charged.0, liquid.0, bc);
            Promise::new(self.wrap.clone())
                .function_call(
                    "near_withdraw",
                    format!("{{\"amount\":\"{both}\"}}").into_bytes(),
                    NearToken::from_yoctonear(1),
                    Gas::from_tgas(GAS_NEAR_WITHDRAW),
                )
                .then(Promise::new(env::current_account_id()).function_call(
                    "on_sell_fee_final",
                    args,
                    NearToken::from_yoctonear(0),
                    Gas::from_tgas(cb),
                ))
                .detach();
            return;
        }
        let args = sell_fee_args(settle, used.0, charged.0, liquid.0, bc);
        self.fee_view(args, "on_sell_fee_final", cb);
    }

    /// v1.6.1: the last step of a fee hop, after `wrap.near_withdraw(fee)` or the late look: the
    /// fee is paid if this account's NEAR now covers it above the floor, else skipped and logged (a
    /// failed unwrap or a payout still not here brought nothing in).
    #[private]
    pub fn on_sell_fee_final(
        &mut self,
        #[serializer(borsh)] settle: SettleArgs,
        #[serializer(borsh)] used: U128,
        #[serializer(borsh)] charged: U128,
        #[serializer(borsh)] liquid: U128,
        #[serializer(borsh)] bc: Option<U128>,
    ) {
        let bc = bc.map_or(0, |b| b.0);
        self.settle_fee(settle, false, used.0, charged.0, bc, RESERVE.min(liquid.0), true, false);
    }
}

impl TradingAccount {
    /// Settlement shared by every swap kind: the fee (`charged`, skipped if it would dip below
    /// RESERVE), the daily window, and the order's fate.
    /// v1.6.1: a sell flagged `fee_hop` whose fee this account's NEAR can't pay yet is settled
    /// after its proceeds (`on_sell_fee`, then `on_sell_fee_final`): a DEX's native payout is a
    /// detached transfer that lands after this callback, a wNEAR payout is a token balance.
    /// Everything else, and a sell this account's NEAR can pay now, settles here as in 1.6.0.
    /// v1.7 (C70-40): `bc` = the builder's charge (`a.builder`; 0 without one), computed by the caller on the
    /// same base and by the same rule as `charged`.
    fn finish_settle(&mut self, a: SettleArgs, failed: bool, used: u128, charged: u128, bc: u128) {
        self.finish_settle_keep(a, failed, used, charged, bc, false);
    }

    /// `finish_settle`; `keep` (v1.7, A-04): a Chain fire whose Q was rebased into its own order in place
    /// (`chain::rebase_order`): the order lives on instead of being consumed. Such a settle never hops (a
    /// held Chain's fee is a buy's NEAR leg, counted up front; WP0).
    fn finish_settle_keep(
        &mut self,
        a: SettleArgs,
        failed: bool,
        used: u128,
        charged: u128,
        bc: u128,
        keep: bool,
    ) {
        // v1.6.1: escrowed route fees are never a fee's NEAR (as in run and chain pay_fee)
        let liquid = free_liquid();
        // v1.7 (C70-40): the builder's charge rides the hop with ours
        let both = charged.saturating_add(bc);
        if both > 0
            && !keep
            && !failed
            && a.counted.0 == 0
            && a.fee_hop.is_some()
            && !fee_fits(liquid, both, RESERVE)
            && env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas())
                >= (GAS_FEE_HOP + a.tail_tgas()) * TGAS
        {
            // step 1: `liquid` = this account's free liquid NEAR at the settle (before the proceeds). v1.7
            // (C70-35): + the sell's unwrap, which runs at the hop's end
            let g = GAS_SELL_FEE_CB + a.tail_tgas();
            return self.fee_view(sell_fee_args(a, used, charged, liquid, bc), "on_sell_fee", g);
        }
        self.settle_fee(a, failed, used, charged, bc, RESERVE, false, keep);
    }

    /// v1.6.1: a fee hop's step: `wrap.ft_balance_of(self)` -> `then` (with `args`, `gas` TGas).
    fn fee_view(&self, args: Vec<u8>, then: &str, gas: u64) {
        let me = env::current_account_id();
        Promise::new(self.wrap.clone())
            .function_call(
                "ft_balance_of",
                format!("{{\"account_id\":\"{me}\"}}").into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_FEE_VIEW),
            )
            .then(Promise::new(me).function_call(
                then,
                args,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(gas),
            ))
            .detach();
    }

    /// The settle itself: the fee (`charged`, skipped if paying it would leave less than `floor`
    /// of free liquid NEAR; RESERVE except after a fee hop), the daily window, and the order's
    /// fate. `hopped`: called at the end of a fee hop. `keep`: see `finish_settle_keep`.
    #[allow(clippy::too_many_arguments)]
    fn settle_fee(
        &mut self,
        a: SettleArgs,
        failed: bool,
        used: u128,
        mut charged: u128,
        mut bc: u128,
        floor: u128,
        hopped: bool,
        keep: bool,
    ) {
        let SettleArgs {
            client_order_id,
            amount,
            counted,
            fee,
            day_start,
            order_id,
            relayer_week,
            relayer_counted,
            proof,
            relayer_gas,
            fee_bps: _,
            native_trade,
            no_reduce,
            wrapped,
            wrap_separate,
            fee_hop: _,
            fire_gas,
            mark,
            builder,
            unwrap_out,
            route,
            auto_unwrap,
        } = a;
        let chain_or_route = route.is_some();
        // Accepted, user-favorable race: concurrent executes may have used the headroom the
        // fee was reserved in. Never dip below RESERVE for a fee, nor (v1.6.1) into escrowed NEAR;
        // skip it and log it. v1.6.1 `reason`: "hop" = a fee hop's proceeds didn't cover it in
        // time, "no_hop" = a sell to NEAR settled without a fee hop (no gas room for one, or a
        // venue settling on the NEAR measured as arrived), "reserve" = anything else (a buy).
        let reason = match (hopped, counted.0) {
            (true, _) => "hop",
            (false, 0) => "no_hop",
            _ => "reserve",
        };
        let liquid = free_liquid();
        if charged > 0 && !fee_fits(liquid, charged, floor) {
            env::log_str(&format!(
                "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"fee_skipped\",\"data\":{{\"client_order_id\":{},\"fee\":\"{}\",\"reason\":\"{reason}\"}}}}",
                jstr(&client_order_id),
                charged
            ));
            charged = 0;
        }
        // v1.7 (C70-40): the builder's charge after ours, under the same floor, skipped and logged the same way
        // (both are read against the NEAR found here, before either transfer)
        let bfee = builder.as_ref().map_or(0, |b| b.fee.0);
        if bc > 0 && !fee_fits(liquid.saturating_sub(charged), bc, floor) {
            env::log_str(&format!(
                "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"builder_fee_skipped\",\"data\":{{\"client_order_id\":{},\"builder\":\"{}\",\"fee\":\"{bc}\",\"reason\":\"{reason}\"}}}}",
                jstr(&client_order_id),
                builder.as_ref().map_or("", |b| b.b.as_str())
            ));
            bc = 0;
        }
        let back = fee
            .0
            .saturating_sub(charged)
            .saturating_add(bfee.saturating_sub(bc))
            .saturating_add(counted.0 - mul_div(counted.0, used, amount.0));
        // v1.5: a Shards sell's fee is on its actual output, which can exceed the reserved maximum
        // (bps of min_out); the excess is paid out of that output and counts as spend. v1.7: the builder's too.
        let extra = charged.saturating_sub(fee.0).saturating_add(bc.saturating_sub(bfee));
        if self.day.start_ns == day_start.0 {
            self.day.spent_yocto = self
                .day
                .spent_yocto
                .saturating_sub(back)
                .saturating_add(extra)
                .min(self.caps.daily_cap_yocto.0);
        }
        if charged > 0 {
            Promise::new(self.fee.fee_recipient.clone())
                .transfer(NearToken::from_yoctonear(charged))
                .detach();
        }
        if let (Some(b), true) = (builder.as_ref(), bc > 0) {
            Promise::new(b.b.clone()).transfer(NearToken::from_yoctonear(bc)).detach();
        }
        // v1.3: filled (anything used) -> order consumed; nothing used -> reopened for retry.
        if let Some(id) = order_id {
            if let Some(mut o) = load_order(id.0) {
                // A1-F4: reopen only on a PROVABLE refund: the swap batch failed (runtime revert),
                // or wrap.near (trusted NEP-141) resolved to 0 used. A user-chosen token_in
                // reporting "0" can't reopen (and so refill) an order: it stays consumed.
                // v1.4.3 (ORDER-001): "wrap resolved 0" only for an ft_transfer_call ON wrap, not
                // for a Plach NEAR buy (token_in == wrap too). Pre-v1.4.3 in-flight callbacks carry
                // no `proof`: the old rule applies to them.
                let wrap_resolved = match proof.as_deref() {
                    Some(p) => p == SwapProof::Wrap.as_str(),
                    None => o.token_in == self.wrap,
                };
                // v1.4.8 (UNR-A-02): a user-chosen token_in resolved to "0" (Successful). An
                // honest NEP-141 does this when the DEX refused the swap (e.g. a min_out the
                // pool can't meet), so consuming the order let a firing key delete stop-losses
                // without a trade: it reopens too. Plach NEAR buys (ORDER-001) and pre-v1.4.3
                // callbacks stay consumed.
                let token_zero = proof.as_deref() == Some(SwapProof::Token.as_str());
                // v1.7 (WP1, O-03, Q10): a partial fill proven by wrap.near's resolve (a buy) or the
                // sold token's (a sell) reduces the order instead of consuming it
                let reduce = !failed
                    && used > 0
                    && used < o.amount_in.0
                    && (wrap_resolved || token_zero)
                    && no_reduce != Some(true);
                let relayer = relayer_gas.is_some();
                if used == 0 && (failed || wrap_resolved || token_zero) {
                    o.pending = false;
                    save_order(id.0, &o);
                    // v1.4.1: a failed relayer fire gives its weekly allowance back, minus the
                    // allowance / 20 floor (RA7-1). v1.4.9 (UNR-A-09): also on a token "0", so an
                    // honest DEX refusal of a relayer sell no longer costs its whole min_out from
                    // the week. A lying token can't refill the week: the floor stays charged, so
                    // at most 20 such fires a week (as for Failed).
                    if let (Some(wk), Some(c)) = (relayer_week, relayer_counted) {
                        let mut w = relayer_week_state();
                        if w.start_ns == wk.0 {
                            w.spent_yocto = w.spent_yocto.saturating_sub(c.0);
                            save_relayer_week(&w);
                        }
                    }
                    // v1.4.9 (UNR-A-10, A-11): a reopened relayer fire moved nothing, so its gas
                    // charge leaves the daily gas tally again: a looping relayer key can no longer
                    // fill the owner's daily cap and block the device. Its real gas is paid within
                    // the automation key's FC allowance (RD8-1), which bounds such loops.
                    if let Some(g) = relayer_gas.filter(|_| self.day.start_ns == day_start.0) {
                        save_day_gas(day_start.0, day_gas(day_start.0).saturating_sub(g.0));
                    }
                    order_event("order_reopened", id.0);
                    fires::on_settled(id.0, true, relayer, native_trade == Some(true), day_start.0);
                } else if keep {
                    // v1.7 (A-04): rebased in place (`order_rebased` logged): the order lives on, its fire
                    // settled as a reduce's is (WP0)
                    fires::on_settled(id.0, false, relayer, false, day_start.0);
                } else if reduce {
                    // v1.7 (C70-83): a remainder that can't pay its own fire completes the order instead
                    if fires::reduce(id.0, &mut o, used, fire_gas, &self.wrap) {
                        fires::on_settled(id.0, false, relayer, false, day_start.0);
                    }
                } else {
                    remove_order_kind(id.0, chain_or_route);
                    order_event(
                        if used == 0 { "order_consumed_unproven_refund" } else { "order_filled" },
                        id.0,
                    );
                }
            }
        }
        // v1.7 (C70-40): a settle with a builder names it and the fee sent to it, not proof it arrived: a transfer to
        // an account that does not exist comes back here, so readers check the receipt (X70-37). 1.6.0's fields stay
        let sent = builder
            .as_ref()
            .map_or(String::new(), |b| format!(",\"builder\":\"{}\",\"builder_fee\":\"{bc}\"", b.b));
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"settled\",\"data\":{{\"client_order_id\":{},\"used\":\"{}\",\"fee\":\"{}\",\"spend_returned\":\"{}\"{sent}}}}}",
            jstr(&client_order_id),
            used,
            charged,
            back
        ));
        // v1.7 (WP6, W-01 U1): the wrapped NEAR the swap gave back, last (after the fee). v1.7 (C70-35): or the wNEAR a
        // wNEAR-paid sell credited (less a fee hop's unwrap): one unwrap, by one rule (a trade is a buy or a sell)
        let refund = wrapped
            .map_or(0, |w| unwrap::refund(amount.0, used, failed, w.0, wrap_separate.unwrap_or(false)));
        let proceeds = if failed || !auto_unwrap.unwrap_or(true) { 0 } else { unwrap_out.map_or(0, |x| x.0) };
        let unwrapping = self.settle_unwrap(&client_order_id, refund.saturating_add(proceeds), mark);
        // C70-58: every settle path ends here, once: its fire is over, unless the unwrap's report is still to land
        // (`on_refund_unwrapped` ends it then). A panic above reverts this with the rest: the fallback
        if !unwrapping {
            upgrade::clear_in_flight(mark);
        }
    }
}

crate::near_json! {
    /// NEAR (native, keeps RESERVE) or FT to the owner. Destination is not a parameter.
    pub fn withdraw_to_owner(&mut self, token: Option<AccountId>, amount: U128) {
        self.assert_device();
        crate::close::assert_not_closing_or_abort_locked();
        if token.as_ref() == Some(&env::current_account_id()) {
            fail("E_BAD_OP");
        }
        // R2-05: a token held by an in-flight route / Nearrr buy can't leave meanwhile
        if let Some(t) = &token {
            chain::assert_free(t.as_str());
        }
        let now = env::block_timestamp();
        // v1.2.1: its gas counts toward the daily cap too (token may be any contract).
        roll_day(&mut self.day, now);
        // v1.6: a signer-kind owner's home is its intents.near balance (spec §5.1)
        let home = self.home_is_intents();
        // v1.3.2: token path = (register +) transfer/unwrap + report callback
        let g = if home {
            self.home_gas(&token)
        } else if token.is_some() {
            GAS_FT_STORAGE + GAS_FT_SEND + GAS_WITHDRAW_CB + 3 * GAS_PER_ACTION
        } else {
            GAS_PER_ACTION
        };
        // v1.4.3 (CAPACCT-001): the non-wNEAR token path attaches MAX_STORAGE_DEPOSIT to
        // `token.storage_deposit` (any contract the device names; a hostile one keeps it): it is
        // charged to the daily spend and must leave RESERVE, like a StorageDeposit op.
        if token.as_ref().is_some_and(|t| t != &self.wrap) {
            ok(check_caps(&mut self.day, &self.caps, now, MAX_STORAGE_DEPOSIT, self.caps.max_trade_yocto.0));
            self.charge_gas(g * TGAS);
            // v1.7 (C70-42 B5b): escrowed route fees are never free NEAR here either (`free_liquid`)
            ok(check_reserve(free_liquid(), MAX_STORAGE_DEPOSIT + 1));
        } else {
            self.charge_gas(g * TGAS);
        }
        if home {
            self.send_home(token, amount.0);
        } else {
            self.send(token, amount.0, self.owner.clone(), true);
        }
    }

    /// v1.3 (device): register a 24/7 order. Nothing moves and nothing is spent now; the
    /// daily cap is charged only when it executes. Storage (<~0.004 NEAR) is paid by the account.
    #[allow(clippy::too_many_arguments)]
    pub fn place_order(
        &mut self,
        token_in: AccountId,
        token_out: AccountId,
        amount_in: U128,
        min_out: U128,
        trigger_meta: String,
        expires_at_ns: U64,
        dexes: Vec<AccountId>,
    ) -> U64 {
        self.assert_device();
        crate::close::assert_not_closing_or_abort_locked();
        // v1.6 / v1.7: parse optional `via`, `route`, `max_out`, and `builder` in a single pass
        // over raw JSON args so signatures stay unchanged and `env::input()` is only read once.
        let (mut via, mut rate, mut route_in, mut max_out, mut builder) = (None, None, None, None, None);
        if let Some(input) = env::input().filter(|i| !i.is_empty()) {
            for (k, v) in crate::json::object_entries(&input).unwrap_or_else(|| fail("E_BAD_ORDER")) {
                match k.as_ref() {
                    "via" => {
                        if let Some((ov, r)) = chain::parse_via(v) {
                            via = Some(ov);
                            rate = r;
                        }
                    }
                    "route" => route_in = chain::route::parse_route_in(v),
                    "max_out" => max_out = venues::order_terms::parse_max_out(v),
                    "builder" => builder = builder::parse_builder(v),
                    _ => {}
                }
            }
        }
        let now = env::block_timestamp();
        // v1.4.3 (SC-2, invariant 10): its gas counts toward the daily cap
        self.charge_device_gas(false);
        let me = env::current_account_id();
        // v1.7 (WP5 5d): the effective config (venues, the grandfathered limits) for this placement
        let d = self.dispatch(now);
        if (via.is_some() && route_in.is_some())
            || amount_in.0 == 0
            || min_out.0 == 0
            || token_in == token_out
            || token_in == me
            || token_out == me
            || trigger_meta.len() > d.max_trigger_meta()
            || dexes.is_empty()
            || dexes.len() > MAX_ORDER_DEXES
            || max_out.is_some_and(|m| m.0 < min_out.0)
        {
            fail("E_BAD_ORDER");
        }
        // v1.5: a Shards order names the token itself as its venue. v1.6: so does a TokenCurve
        // order; a curve venue that is never an order DEX (meme.cooking presale) is refused.
        // v1.7 (WP5 5e): resolved against the effective table (base and dispatchable overlay rows)
        if dexes.iter().any(|x| !order_dex(&d, x)) {
            fail("E_BAD_DEX");
        }
        // v1.6 (routing C.1): a Chain order's legs (floor = min_out on the final token)
        // v1.7 (O-04): a real ratio (it rides in `via`, so only with legs)
        ok(chain::check_rate(rate.as_ref()));
        if let Some(v) = &via {
            ok(chain::check_via(v, &token_in, &token_out, &dexes, &me));
            // V16-10: no Chain-order leg on a callback-chain venue (Kelytra, Nearrr)
            ok(chain::check_via_venues(v, &d));
        }
        // v1.7 (WP5 5d): a new Chain order is a new entry on CHAIN_ORDERS
        if via.is_some() {
            d.require(platform::model::F_CHAIN_ORDERS);
        }
        if route_in.is_some() {
            d.require(platform::model::F_ROUTE_ORDERS);
        }
        // v1.7 (WP5 5d): a new order names venues on for a new order (`enabled`, `orderable`), and
        // a Chain / Route order's legs venues on for a leg too
        for x in dexes.iter() {
            d.venue(x.as_str(), platform::dispatch::Use::order(false));
        }
        let mut dexes = dexes;
        let mut stored_route: Option<chain::route::RouteClass> = None;
        if let Some(rc) = &route_in {
            for e in &rc.edges {
                for x in &e.venues {
                    d.venue(x.as_str(), platform::dispatch::Use::order(true));
                }
            }
            dexes = ok(chain::route::check_route_class(
                rc,
                &token_in,
                &token_out,
                &dexes,
                &d,
                &self.wrap,
                &me,
            ));
            stored_route = Some(chain::route::RouteClass::from_checked(rc, &dexes));
        }
        if let Some(v) = &via {
            for x in [&v.leg1_dex, &v.leg2_dex] {
                d.venue(x.as_str(), platform::dispatch::Use::order(true));
            }
        }
        if now >= expires_at_ns.0 {
            fail("E_EXPIRED");
        }
        // v1.7 (WP6, T15 removed: docs/contracts/ta-170-time-rules.md): any expiry after now, or never
        // (u64::MAX); storage is bounded by the open-order count below
        // prune expired (v1.7: at most PRUNE_CAP), then bound the live ones
        let mut index = order_index();
        if prune_expired(&mut index, now) >= d.max_open_orders() {
            fail("E_ORDER_LIMIT");
        }
        let id: u64 = env::storage_read(K_ORDER_NEXT).map_or(1, |b| u64_from(&b));
        // v1.7 (K2): a placement never takes a copy-trade id (sequential ids from 1 can't reach
        // 2^62; a counter there is refused)
        if id >= COPY_ORDER_BASE {
            fail("E_ORDER_ID");
        }
        env::storage_write(K_ORDER_NEXT, &(id + 1).to_le_bytes());
        index.push((id, expires_at_ns.0));
        set_order_index(&index);
        if let Some(v) = &via {
            chain::save_via(id, v);
        }
        if let Some(ro) = &stored_route {
            chain::save_order_route(id, ro);
        }
        if let Some(r) = &rate {
            chain::save_rate(id, r);
        }
        if let Some(m) = max_out {
            venues::order_terms::save(id, m);
        }
        if let Some(b) = &builder {
            builder::save_order(id, b);
        }
        save_order(
            id,
            &Order {
                token_in,
                token_out,
                amount_in,
                min_out,
                trigger_meta,
                expires_at_ns,
                dexes,
                pending: false,
            },
        );
        // v1.7 (C70-42 B5b): escrowed route fees are never free NEAR here either (`free_liquid`)
        ok(check_reserve(free_liquid(), 0));
        order_event("order_placed", id);
        U64(id)
    }

    /// v1.3: device key, or the owner's wallet (1 yocto). Never the automation key.
    #[payable]
    pub fn cancel_order(&mut self, order_id: U64) {
        let owner = env::predecessor_account_id() == self.owner;
        if owner {
            self.assert_owner();
        } else {
            self.assert_device();
            // v1.4.3 (SC-2): charged, never refused (a safety action)
            self.charge_device_gas(true);
        }
        if load_order(order_id.0).is_none() {
            fail("E_NO_ORDER");
        }
        // v1.7 (O-08): a cancel prunes nothing (as 1.6.0; the contracts lane, 2026-10-05)
        remove_order(order_id.0);
        order_event("order_cancelled", order_id.0);
        if owner {
            platform::controls::carry_from_input();
        }
    }
}

#[near]
impl TradingAccount {
    /// v1.3 (device): one-click revoke of 24/7 automation (deletes the automation key). v1.7
    /// (C70-81, plan D10): 1.6.0's meaning kept, for the whole slot (`automation::revoke`); the pause
    /// is the device's `Op::PauseAutomation`.
    pub fn revoke_automation(&mut self) {
        self.assert_device();
        crate::close::assert_not_closing();
        // v1.4.3 (SC-2): charged, never refused (a safety action)
        self.charge_device_gas(true);
        self.revoke();
    }
}

crate::near_json! {
    /// Device: lower the caps (applies now). v1.7 (WP4, A-18 / UNR-C-18): an explicit withdraw cap
    /// above the new daily cap comes down to it (`withdraw_cap_set`); one that follows the daily cap
    /// (never set) follows it down by itself.
    pub fn lower_caps(&mut self, caps: Caps) {
        self.assert_device();
        crate::close::assert_not_closing();
        // v1.4.3 (SC-2): charged, never refused (a safety action)
        self.charge_device_gas(true);
        ok(check_lower(&self.caps, &caps));
        let daily = caps.daily_cap_yocto.0;
        self.caps = caps;
        if intents::withdraw_cap().is_some_and(|w| w > daily) {
            self.set_withdraw_cap(Some(U128(daily)), None);
        }
    }

    // ---------------- owner methods (predecessor == owner, 1 yocto) ----------------

    #[payable]
    pub fn owner_add_key(&mut self, public_key: PublicKey, kind: KeyKind) {
        self.assert_owner();
        self.add_key(public_key, kind);
        platform::controls::carry_from_input();
    }

    /// v1.7 (WP6s, C70-87): one approval adds and removes device keys (a device switch; with no adds,
    /// "sign out everywhere"). `switch_keys` has the rules.
    #[payable]
    pub fn owner_switch_keys(&mut self, add: Vec<PublicKey>, remove: Vec<PublicKey>) {
        self.assert_owner();
        self.switch_keys(add, remove);
        platform::controls::carry_from_input();
    }
}

// v1.6: owner action bodies shared by the predecessor door (`owner_*`, assert_owner) and the
// signed door (`owner_signed`). Moved verbatim; no body reads predecessor or deposit.
impl TradingAccount {
    fn check_key_storage(&self, add: &[PublicKey], keep_gas: u64, tag: [u8; 8]) {
        if add.is_empty() {
            return;
        }
        let hold = self.owner_hold();
        if hold > 0 && chain::escrow_total() > 0 {
            self.sweep(keep_gas);
        }
        let byte_cost = env::storage_byte_cost().as_yoctonear();
        let bytes: u128 = add
            .iter()
            .map(|k| {
                // NEAR Protocol 88 stores ML-DSA-65 access keys as 33-byte hashes on-chain.
                let key_len = if k.as_bytes().len() > 65 { 33u128 } else { k.as_bytes().len() as u128 };
                40u128 + 4 + key_len + 40 + 40 + DEVICE_METHODS.len() as u128 + 200
            })
            .sum();
        let stake = bytes.saturating_mul(byte_cost);
        if hold > 0 {
            let free = liquid_balance().saturating_sub(self.owner_hold());
            if chain::escrow_total() > 0 {
                ok(check_reserve(free, stake));
            } else if free < stake {
                fail("E_HELD_BALANCE");
            }
        }
        // UNR-E-06: always record pending key-install storage hold even when `hold == 0` so
        // same-block `execute` / `place_order` / `owner_withdraw` see the deferred stake.
        push_key_hold(tag, stake);
    }

    pub(crate) fn add_key(&mut self, public_key: PublicKey, kind: KeyKind) {
        crate::close::assert_not_closing();
        if public_key.curve_type() == near_sdk::CurveType::MLDSA65 {
            fail("E_BAD_KEYS");
        }
        let me = env::current_account_id();
        let p = Promise::new(me.clone());
        match kind {
            // v1.4.1 (B1-L1): an existing key is not a silent no-op: `on_key_added` sees the failed
            // AddKey and replaces the key (DeleteKey + AddKey, one batch) with DEVICE_METHODS.
            KeyKind::FunctionCall => {
                if is_relayer(&public_key) {
                    fail("E_AUTOMATION_KEY");
                }
                let tag = key_hold_tag(b"ak", public_key.as_bytes());
                self.check_key_storage(std::slice::from_ref(&public_key), GAS_KEY_ADDED_CB + GAS_OVERHEAD, tag);
                p.add_access_key_allowance(
                    public_key.clone(),
                    Allowance::Unlimited,
                    me.clone(),
                    DEVICE_METHODS,
                )
                // callbacks: small static gas + ALL leftover (weight 1), so this works at the
                // app's 20 TGas (1.7.0's code no longer fits near-workspaces' 10 TGas default);
                // owner-paid, not a device path.
                .then(Promise::new(me).function_call_weight(
                    "on_key_added",
                    format!("{{\"public_key\":{}}}", jstr(&String::from(&public_key))).into_bytes(),
                    NearToken::from_yoctonear(0),
                    Gas::from_gas(GAS_KEY_ADDED_CB),
                    GasWeight(1),
                ))
            }
        }
        .detach();
    }

    /// v1.7 (WP6s, C70-87): `owner_switch_keys` and the signed `SwitchKeys` op: `check_switch`, then each key its
    /// own receipt (AddKey as a FunctionCall key with DEVICE_METHODS per add, DeleteKey per remove, adds first), so a
    /// key already gone fails only itself, joined under ONE callback, `on_keys_switched`: per-key callbacks
    /// (`add_key` / `remove_key`'s) put 32 keys past 300 TGas (36.36 TGas static per add, 13.18 per remove). The
    /// events are theirs, per key. The single-key doors keep their per-key callbacks.
    pub(crate) fn switch_keys(&mut self, add: Vec<PublicKey>, remove: Vec<PublicKey>) {
        crate::close::assert_not_closing();
        self.check_switch(&add, &remove);
        let cb_gas = keys_switched_gas(add.len() as u64, remove.len() as u64);
        let tag = key_hold_tag(b"sk", &near_sdk::borsh::to_vec(&add).unwrap_or_default());
        self.check_key_storage(&add, cb_gas + GAS_OVERHEAD, tag);
        let me = env::current_account_id();
        let mut keys = add
            .iter()
            .map(|k| {
                Promise::new(me.clone()).add_access_key_allowance(
                    k.clone(),
                    Allowance::Unlimited,
                    me.clone(),
                    DEVICE_METHODS,
                )
            })
            .chain(remove.iter().map(|k| Promise::new(me.clone()).delete_key(k.clone())));
        // check_switch refused an empty switch
        let first = keys.next().unwrap_or_else(|| fail("E_OPS"));
        let args = near_sdk::borsh::to_vec(&(&add, &remove)).unwrap_or_else(|_| fail("E_STATE"));
        keys.fold(first, Promise::and)
            .then(Promise::new(me).function_call_weight(
                "on_keys_switched",
                args,
                NearToken::from_yoctonear(0),
                Gas::from_gas(keys_switched_gas(add.len() as u64, remove.len() as u64)),
                GasWeight(1),
            ))
            .detach();
    }

    /// v1.7 (WP6s): a switch's refusals, before any promise, in this order: no key (`E_OPS`); more than
    /// MAX_SWITCH_KEYS in all (`E_TOO_MANY_KEYS`); a key twice in `add`, twice in `remove` or in both (`E_DUP_KEY`);
    /// a `remove` of the automation key or a relayer role-set member, or an `add` of a relayer key
    /// (`E_AUTOMATION_KEY`: a switch never touches 24/7, where `owner_remove_key` of the automation key revokes it).
    pub(crate) fn check_switch(&self, add: &[PublicKey], remove: &[PublicKey]) {
        let n = add.len() + remove.len();
        if n == 0 {
            fail("E_OPS");
        }
        if n > MAX_SWITCH_KEYS {
            fail("E_TOO_MANY_KEYS");
        }
        if add.iter().chain(remove.iter()).any(|k| k.curve_type() == near_sdk::CurveType::MLDSA65) {
            fail("E_BAD_KEYS");
        }
        let all: Vec<&PublicKey> = add.iter().chain(remove).collect();
        if all.iter().enumerate().any(|(i, k)| all[..i].contains(k)) {
            fail("E_DUP_KEY");
        }
        let relayers = relayer_keys();
        let auto = self.automation_key();
        if add.iter().any(|k| relayers.contains(k))
            || remove.iter().any(|k| relayers.contains(k) || auto.as_ref() == Some(k))
        {
            fail("E_AUTOMATION_KEY");
        }
    }
}

crate::near_json! {
    /// v1.4.1 (B1-L1): AddKey failed = the key already exists -> replace it in one batch so it
    /// gets the current DEVICE_METHODS; `on_key_replaced` reports the outcome.
    #[private]
    pub fn on_key_added(&mut self, public_key: PublicKey) {
        release_key_hold(key_hold_tag(b"ak", public_key.as_bytes()));
        let pk = jstr(&String::from(&public_key));
        if near_sdk::is_promise_success() {
            key_event(&pk, false, true);
            return;
        }
        if is_relayer(&public_key) || self.automation_key().as_ref() == Some(&public_key) {
            key_event(&pk, false, false);
            return;
        }
        let me = env::current_account_id();
        Promise::new(me.clone())
            .delete_key(public_key.clone())
            .add_access_key_allowance(public_key, Allowance::Unlimited, me.clone(), DEVICE_METHODS)
            .then(Promise::new(me).function_call_weight(
                "on_key_replaced",
                format!("{{\"public_key\":{pk}}}").into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_gas(GAS_KEY_CB),
                GasWeight(1),
            ))
            .detach();
    }

    #[private]
    pub fn on_key_replaced(&mut self, public_key: PublicKey) {
        key_event(&jstr(&String::from(&public_key)), true, near_sdk::is_promise_success());
    }

    /// v1.6: `device_key_removed{public_key, ok}` after a device key's DeleteKey (ok: false = the
    /// key did not exist).
    #[private]
    pub fn on_key_removed(&mut self, public_key: PublicKey) {
        key_removed_event(&public_key, near_sdk::is_promise_success());
    }
}

#[near]
impl TradingAccount {
    /// v1.7 (WP6s, C70-87): a switch's one callback. Result i is key i of `add` then `remove` (the order
    /// `switch_keys` joined them). Per key, the events the per-key callbacks emit: an add that landed
    /// `device_key_added{replaced: false, ok: true}` (`on_key_added`), a remove `device_key_removed{ok}`
    /// (`on_key_removed`). An add that failed is listed already (B1-L1): each such key is replaced in its OWN receipt
    /// (DeleteKey + AddKey(DEVICE_METHODS) of that key alone, so it lands whole or not at all, and one key's failure,
    /// e.g. its storage balance, never fails another key's replace; CTO 27 Nov 19:15Z), joined under ONE
    /// `on_keys_replaced`, which reports each from its own result (`on_key_replaced`'s event).
    #[private]
    pub fn on_keys_switched(
        &mut self,
        #[serializer(borsh)] add: Vec<PublicKey>,
        #[serializer(borsh)] remove: Vec<PublicKey>,
    ) {
        release_key_hold(key_hold_tag(b"sk", &near_sdk::borsh::to_vec(&add).unwrap_or_default()));
        let n = add.len();
        let mut listed = vec![];
        let mut relayers: Option<(Vec<PublicKey>, Option<PublicKey>)> = None;
        for (i, k) in add.into_iter().enumerate() {
            if landed(i) {
                key_event(&jstr(&String::from(&k)), false, true);
            } else {
                let (rel, auto) = relayers.get_or_insert_with(|| (relayer_keys(), self.automation_key()));
                if rel.contains(&k) || auto.as_ref() == Some(&k) {
                    key_event(&jstr(&String::from(&k)), false, false);
                } else {
                    listed.push(k);
                }
            }
        }
        for (j, k) in remove.iter().enumerate() {
            key_removed_event(k, landed(n + j));
        }
        let me = env::current_account_id();
        let mut replaces = listed.iter().map(|k| {
            Promise::new(me.clone()).delete_key(k.clone()).add_access_key_allowance(
                k.clone(),
                Allowance::Unlimited,
                me.clone(),
                DEVICE_METHODS,
            )
        });
        let Some(first) = replaces.next() else {
            return;
        };
        replaces
            .fold(first, Promise::and)
            .then(Promise::new(me).function_call_weight(
                "on_keys_replaced",
                near_sdk::borsh::to_vec(&listed).unwrap_or_else(|_| fail("E_STATE")),
                NearToken::from_yoctonear(0),
                Gas::from_gas(keys_cb_gas(listed.len() as u64)),
                GasWeight(1),
            ))
            .detach();
    }

    /// v1.7 (WP6s): each replace receipt's outcome, result i for key i, one `device_key_added{replaced: true, ok}`
    /// per key, as `on_key_replaced`.
    #[private]
    pub fn on_keys_replaced(&mut self, #[serializer(borsh)] public_keys: Vec<PublicKey>) {
        for (i, k) in public_keys.iter().enumerate() {
            key_event(&jstr(&String::from(k)), true, landed(i));
        }
    }
}

crate::near_json! {
    /// Note: a gas key's remaining balance is burnt by DeleteKey; near-sdk 5.29 has no
    /// WithdrawFromGasKey action, so the owner should drain it first (see README).
    /// v1.2: unregister from a DCL-kind DEX. v1.7 (DCL240-2, C70-02): refused `E_BAD_DEX` for
    /// every venue: DCL 2.4.x has no storage_unregister (the call could only burn gas), and only
    /// DCL rows were ever accepted. The method name stays (no method removals); an account
    /// registered before 1.7.0 keeps its 0.1 N on DCL.
    #[payable]
    pub fn owner_reclaim_dex_storage(&mut self, dex: AccountId) {
        self.assert_owner();
        self.reclaim_dex_storage(dex);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn reclaim_dex_storage(&mut self, _dex: AccountId) {
        crate::close::assert_not_closing();
        fail("E_BAD_DEX")
    }
}

crate::near_json! {
    /// v1.3: install (or rotate) the automation key: FC key, receiver self, methods
    /// [execute_order] only, gas allowance `allowance` (>= 0.5 NEAR; bounds gas a compromised
    /// key can burn). v1.7 (WP10, plan §5.12): any NEW key (`E_KEY_IN_ROLE`; the current plain
    /// key's same-key refill is the one exception), `gas_key` installs a NEP-611 gas key with
    /// `lanes` nonce lanes (default `gas_key_nonces`) and no allowance; it becomes current when its
    /// AddKey lands (`retire_now`) and the old key is retired, deleted when not in flight.
    #[payable]
    pub fn owner_set_automation_key(
        &mut self,
        public_key: PublicKey,
        allowance: U128,
        gas_key: Option<bool>,
        lanes: Option<u32>,
    ) {
        self.assert_owner();
        self.set_automation_key(public_key, allowance, gas_key.unwrap_or(false), lanes);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn set_automation_key(
        &mut self,
        public_key: PublicKey,
        allowance: U128,
        gas: bool,
        lanes: Option<u32>,
    ) {
        self.rotate(public_key, allowance.0, gas, lanes, None, true, 0);
    }
}

crate::near_json! {
    /// A1-F2: records the automation key after DeleteKey(old)+AddKey(new) succeeded; on failure
    /// nothing changes (the old key, if any, is still installed and stored).
    /// C1-M1: success = DeleteKey(old) + AddKey(new) both landed -> `old` leaves the relayer role
    /// set; failure = nothing changed on chain -> a newly added `public_key` leaves it.
    /// v1.7 (WP10): `kind` and `lanes` ride in 1.7.0 receipts (absent in a 1.6.0 one); the rules
    /// are `automation::automation_set`'s.
    #[private]
    pub fn on_automation_set(
        &mut self,
        public_key: PublicKey,
        old: Option<PublicKey>,
        added: Option<bool>,
        kind: Option<String>,
        lanes: Option<u32>,
    ) {
        self.automation_set(public_key, old, added, kind, lanes);
    }
}

#[near]
impl TradingAccount {
    /// v1.3: revoke 24/7 automation, 1.6.0's meaning (no arguments; v1.7, C70-81: for the whole
    /// slot, `automation::revoke`). The pause is `owner_pause_automation`.
    #[payable]
    pub fn owner_revoke_automation(&mut self) {
        self.assert_owner();
        self.revoke();
        platform::controls::carry_from_input();
    }

    /// v1.7 (C70-81, plan D10): pause the automation slot, the keys kept; only the owner lifts it
    /// (`owner_resume_automation`).
    #[payable]
    pub fn owner_pause_automation(&mut self) {
        self.assert_owner();
        self.pause(true);
        platform::controls::carry_from_input();
    }

    /// v1.7 (WP10): lifts any pause of the automation slot (the device's and the owner's).
    #[payable]
    pub fn owner_resume_automation(&mut self) {
        self.assert_owner();
        self.resume(true);
        platform::controls::carry_from_input();
    }

    /// v1.7 (WP10, plan §5.12; permissionless): deletes retired and dead relayer keys once the
    /// account is not in flight (a few per call).
    pub fn retry_dead_keys(&mut self) {
        crate::close::assert_not_closing();
        self.sweep_keys(true, automation::SWEEP_KEEP);
    }

    /// v1.7 (WP10): the automation slot: the current key, `next`, an install in flight, and every
    /// relayer key with its `rl` flags (`F_*` in platform/roles.rs) and gas-key lanes.
    pub fn get_automation(&self) -> AutomationView {
        let rl = platform::roles::load_rl();
        let keys = relayer_keys_or_empty()
            .into_iter()
            .map(|public_key| AutomationKeyView {
                flags: rl.flags(&public_key),
                lanes: automation::gas_lanes(&public_key),
                public_key,
            })
            .collect();
        AutomationView {
            current: self.automation_key(),
            installing: env::storage_read(K_INSTALLING)
                .and_then(|b| near_sdk::borsh::from_slice::<PublicKey>(&b).ok()),
            keys,
        }
    }
}

crate::near_json! {
    #[payable]
    pub fn owner_remove_key(&mut self, public_key: PublicKey) {
        self.assert_owner();
        self.remove_key(public_key);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn remove_key(&mut self, public_key: PublicKey) {
        if public_key.curve_type() == near_sdk::CurveType::MLDSA65 {
            fail("E_BAD_KEYS");
        }
        // a relayer key: same path as revoke (stays a relayer until deletion is confirmed).
        // v1.4.3 (PROMISEORDER-001): the automation key goes through clear_automation, which puts
        // it in the role set (materializing a legacy <= v1.4.1 set) BEFORE `ak` is removed.
        if self.automation_key().as_ref() == Some(&public_key) {
            self.revoke();
            return;
        }
        // v1.4.4 (RA-1): any other role-set member is a pending install or a retirement in flight:
        // one automation change at a time (a stuck entry: owner_clear_relayer_key).
        if relayer_keys().contains(&public_key) {
            fail("E_AUTOMATION_BUSY");
        }
        // device_key_removed{public_key, ok}, reported by on_key_removed (as device_key_added)
        let me = env::current_account_id();
        Promise::new(me.clone())
            .delete_key(public_key.clone())
            .then(Promise::new(me).function_call_weight(
                "on_key_removed",
                format!("{{\"public_key\":{}}}", jstr(&String::from(&public_key))).into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_gas(GAS_KEY_CB),
                GasWeight(1),
            ))
            .detach();
    }
}

crate::near_json! {
    /// v1.4.4 (SC-8): drops a role-set entry that is not the current automation key and not an
    /// install in flight (a retired key whose DeleteKey failed, e.g. a legacy key whose AddKey
    /// never landed). Proof comes from the chain, not the argument: DeleteKey(pk) runs first, and
    /// the entry leaves the set once it either succeeded (deleted now) or failed (DeleteKey fails
    /// only when the key does not exist). No automation AddKey(pk) can be pending meanwhile: the
    /// only one is owner_set_automation_key, which is refused while pk is a non-current member.
    #[payable]
    pub fn owner_clear_relayer_key(&mut self, public_key: PublicKey) {
        self.assert_owner();
        self.clear_relayer_key(public_key);
        platform::controls::carry_from_input();
    }

    /// UNR-D-22: owner recovery door for an orphaned route/order storage stake (`sk+<id>`) when
    /// no upgrade is in flight and `id` does not name a live unexpired route.
    #[payable]
    pub fn owner_release_stake(&mut self, id: String) {
        self.assert_owner();
        self.release_stake_body(id);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn release_stake_body(&mut self, id: String) {
        if upgrade::in_flight() {
            fail("E_IN_FLIGHT");
        }
        if chain::load_route(&id).is_some_and(|r| {
            matches!(r.state, chain::RouteState::Funded | chain::RouteState::Pulled)
                && !r.expired(env::block_timestamp())
        }) {
            fail("E_ROUTE_PENDING");
        }
        if !stake::release_orphaned(&id) {
            fail("E_BAD_OP");
        }
    }

    pub(crate) fn clear_relayer_key(&mut self, public_key: PublicKey) {
        if public_key.curve_type() == near_sdk::CurveType::MLDSA65 {
            fail("E_BAD_KEYS");
        }
        if !relayer_keys().contains(&public_key) {
            fail("E_NO_KEY");
        }
        // the current key or `next`: owner_revoke_automation (v1.7, WP10: a slot key is
        // never deleted under the slot)
        if self.automation_key().as_ref() == Some(&public_key)
            || platform::roles::load_rl().flags(&public_key) & platform::roles::F_NEXT != 0
        {
            fail("E_AUTOMATION_KEY");
        }
        // v1.7 (WP10 review m2): nor while a DeleteKey of it, or its own AddKey after a vacate, is in flight
        if env::storage_has_key(K_INSTALLING)
            || platform::roles::load_rl().flags(&public_key) & platform::roles::F_DELETING != 0
        {
            fail("E_AUTOMATION_BUSY");
        }
        let me = env::current_account_id();
        Promise::new(me.clone())
            .delete_key(public_key.clone())
            .then(Promise::new(me).function_call(
                "on_relayer_key_cleared",
                format!("{{\"public_key\":{}}}", jstr(&String::from(&public_key))).into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_gas(GAS_RELAYER_DELETE_CB),
            ))
            .detach();
    }
}

crate::near_json! {
    /// v1.4.4 (SC-8): the key is gone either way (deleted now, or absent: DeleteKey failed).
    /// v1.7 (WP10, review M5): a failed DeleteKey no longer reads as "absent": the key stays a
    /// relayer, dead (a gas key above 1 N is still there).
    #[private]
    pub fn on_relayer_key_cleared(&mut self, public_key: PublicKey) {
        let existed = near_sdk::is_promise_success();
        // v1.4.5 (RA4-1): never a slot key (the current one may have been installed after the clear
        // was accepted): the invariant "ak is in the role set" holds under every receipt order.
        self.key_deleted(&public_key, existed);
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"relayer_key_cleared\",\"data\":{{\"public_key\":{},\"existed\":{existed}}}}}",
            jstr(&String::from(&public_key))
        ));
    }

    /// C1-M1: DeleteKey of a relayer key confirmed -> it leaves the role set. On failure it stays
    /// (still treated as a relayer: sell-only, weekly allowance, no device methods).
    #[private]
    pub fn on_relayer_key_deleted(&mut self, public_key: PublicKey) {
        let ok = near_sdk::is_promise_success();
        self.key_deleted(&public_key, ok);
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"relayer_key_deleted\",\"data\":{{\"public_key\":{},\"ok\":{ok}}}}}",
            jstr(&String::from(&public_key))
        ));
    }

    #[payable]
    pub fn owner_withdraw(&mut self, token: Option<AccountId>, amount: U128, to: AccountId) {
        self.assert_owner();
        self.send(token, amount.0, to, false);
        platform::controls::carry_from_input();
    }

    /// v1.3.2 / v1.7 (C70-52): one owner signature empties the account to `to`: unlocked listed
    /// tokens up to `MAX_WITHDRAW_TOKENS_170` trimmed to attached gas, wNEAR (unwrapped when not
    /// in flight or locked), and native NEAR above holds and kept registration budgets. Locked
    /// items skip (`owner_withdraw_skipped{reason:"locked"}`) instead of failing `E_Q_BUSY`.
    #[payable]
    pub fn owner_withdraw_all(&mut self, to: AccountId, tokens: Vec<AccountId>) {
        self.assert_owner();
        self.withdraw_all(to, tokens);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn check_withdraw_all_to(&self, to: &AccountId) {
        let me = env::current_account_id();
        if *to == me
            || *to == self.wrap
            || *to == verifier()
            || to.as_str() == crate::intents::DEFAULT_INTENTS
            || (self.home_is_intents() && *to == self.owner)
        {
            fail("E_BAD_OP");
        }
    }

    pub(crate) fn withdraw_all(&mut self, to: AccountId, tokens: Vec<AccountId>) {
        self.check_withdraw_all_to(&to);
        let me = env::current_account_id();
        let mut list: Vec<AccountId> = Vec::new();
        for t in tokens {
            if t == me || t == self.wrap {
                continue; // wrap is always included (unwrapped)
            }
            if !list.contains(&t) {
                list.push(t);
            }
        }
        if list.len() > MAX_WITHDRAW_TOKENS_170 {
            fail("E_TOO_MANY_TOKENS");
        }
        let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
        let base_gas = GAS_WITHDRAW_ALL_ENTRY_BASE * TGAS;
        let step_gas = GAS_WITHDRAW_ALL_ENTRY_STEP * TGAS;
        if left < base_gas {
            fail("E_GAS");
        }
        let mut entry_keep: u128 = 0;
        let mut free: Vec<AccountId> = Vec::with_capacity(list.len());
        for t in list {
            if let Some((_, until)) = chain::lock_of(t.as_str()) {
                withdraw_skipped_until(t.as_str(), 0, &to, "locked", until);
                entry_keep = entry_keep.saturating_add(MAX_STORAGE_DEPOSIT + 1 + lock_keep(t.as_str()));
            } else {
                free.push(t);
            }
        }
        let cap = ((left - base_gas) / step_gas) as usize;
        if free.len() > cap {
            let trimmed = free.split_off(cap);
            for t in &trimmed {
                entry_keep = entry_keep.saturating_add(MAX_STORAGE_DEPOSIT + 1 + lock_keep(t.as_str()));
            }
            let toks = trimmed.iter().map(|t| jstr(t.as_str())).collect::<Vec<_>>().join(",");
            env::log_str(&format!(
                "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_skipped_gas\",\"data\":{{\"tokens\":[{toks}]}}}}"
            ));
        }
        let k = free.len() as u64;
        let cb_tgas = GAS_WITHDRAW_ALL_BASE + k * GAS_WITHDRAW_ALL_PER_TOKEN;
        self.sweep((GAS_VIEW + k * (2 * GAS_VIEW) + cb_tgas) * TGAS + GAS_OVERHEAD);
        let q = |c: &AccountId, m: &str, who: &AccountId| {
            env::promise_create(
                c.clone(),
                m,
                format!("{{\"account_id\":\"{}\"}}", who).as_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_VIEW),
            )
        };
        let mut idx = vec![q(&self.wrap, "ft_balance_of", &me)];
        for t in &free {
            idx.push(q(t, "ft_balance_of", &me));
        }
        for t in &free {
            idx.push(q(t, "storage_balance_of", &to));
        }
        let mut probed = false;
        if owner_auth::OwnerKind::from_id(to.as_str()) == owner_auth::OwnerKind::Named {
            // UNR-E-25: probe must respect withdraw_hold() (including escrow RESERVE) and fail closed.
            let hold = self.withdraw_hold();
            if liquid_balance().saturating_sub(hold) < 1 {
                fail(if hold > 0 { "E_HELD_BALANCE" } else { "E_RESERVE" });
            }
            let p = env::promise_batch_create(&to);
            env::promise_batch_action_transfer(p, NearToken::from_yoctonear(1));
            idx.push(p);
            probed = true;
        }
        let all = env::promise_and(&idx);
        let args = serde_json::to_vec(&WithdrawAllArgs {
            to,
            tokens: free,
            keep: (entry_keep > 0).then_some(U128(entry_keep)),
            probed: probed.then_some(true),
        })
        .unwrap_or_else(|_| fail("E_JSON"));
        env::promise_then(
            all,
            me,
            "on_withdraw_all_balances",
            &args,
            NearToken::from_yoctonear(0),
            Gas::from_tgas(cb_tgas),
        );
    }
}

crate::near_json! {
    /// C70-52 WD4: locks and flight state relevant to `withdraw_all` / recovery UIs.
    pub fn get_locks(&self, tokens: Vec<AccountId>) -> LocksView {
        LocksView {
            wrap: chain::lock_of(self.wrap.as_str()).map(|(h, u)| (h, U64(u))),
            tokens: tokens
                .into_iter()
                .map(|t| {
                    let lock = chain::lock_of(t.as_str()).map(|(h, u)| (h, U64(u)));
                    (t, lock)
                })
                .collect(),
            in_flight: upgrade::in_flight_until().map(U64),
            route_live: chain::in_flight_count() > 0,
            measure: chain::lock_of(unwrap::K_MEASURE).is_some(),
            ceiling: MAX_WITHDRAW_TOKENS_170,
        }
    }

    #[private]
    pub fn on_withdraw_all_balances(
        &mut self,
        to: AccountId,
        tokens: Vec<AccountId>,
        keep: Option<U128>,
        probed: Option<bool>,
    ) {
        let me = env::current_account_id();
        let n = tokens.len() as u64;
        let results = env::promise_results_count();
        if probed.unwrap_or(false) {
            let probe_idx = 1 + 2 * n;
            let probe_ok =
                probe_idx < results && !matches!(env::promise_result_checked(probe_idx, 0), Err(PromiseError::Failed));
            if !probe_ok {
                env::log_str(&format!(
                    "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_refused\",\"data\":{{\"to\":\"{to}\",\"reason\":\"no_account\"}}}}"
                ));
                return;
            }
        }
        // v1.4.3 (RESDISC-001): an unreadable balance (failed read, > 64 bytes, not a U128) is
        // reported as `owner_withdraw{amount: "0", ok: false}` instead of being skipped silently.
        let bal = |i: u64, t: &AccountId| -> u128 {
            match env::promise_result_checked(i, 64)
                .ok()
                .and_then(|b| serde_json::from_slice::<U128>(&b).ok())
            {
                Some(v) => v.0,
                None => {
                    withdraw_event(t.as_str(), 0, &to, false);
                    0
                }
            }
        };
        let registered = |i: u64| -> bool {
            matches!(env::promise_result_checked(i, 512), Ok(b) if !b.is_empty() && b.as_slice() != b"null")
        };
        let mut finals = Vec::new();
        let mut report: Vec<(AccountId, U128)> = Vec::new();
        // v1.4.8 (UNR-A-03): every deposit below is paid from the native liquid balance NOW (the
        // unwrap lands later). Spend within it, cheapest items first (1 yocto each, then the
        // registrations), and report what doesn't fit instead of reverting the whole receipt.
        // F1 / INDEP-1: expired routes settle first (their fee leaves before the read). W20: on the gas beyond what this
        // callback schedules (the unwrap, a registration and a transfer a token, the report) and GAS_OVERHEAD
        self.sweep(
            (GAS_NEAR_WITHDRAW + n * (GAS_FT_STORAGE + GAS_FT_SEND) + GAS_REPORT_CB) * TGAS + GAS_OVERHEAD,
        );
        let entry_keep = keep.map_or(0, |k| k.0);
        let mut budget = liquid_balance().saturating_sub(self.withdraw_hold()).saturating_sub(entry_keep);
        let mut keep_out = entry_keep;
        let holder = format!("wa:{}", owner_auth::hex(&env::random_seed_array()[..8]));
        let w = bal(0, &self.wrap);
        if w > 0 {
            if let Some(until) = upgrade::in_flight_until() {
                withdraw_skipped_until(self.wrap.as_str(), w, &to, "in_flight", until);
                keep_out = keep_out.saturating_add(1 + lock_keep(self.wrap.as_str()));
            } else if let Some((_, until)) = chain::lock_of(self.wrap.as_str()) {
                withdraw_skipped_until(self.wrap.as_str(), w, &to, "locked", until);
                keep_out = keep_out.saturating_add(1 + lock_keep(self.wrap.as_str()));
            } else if lock_and_spend(self.wrap.as_str(), &holder, 1, &mut budget) {
                finals.push(env::promise_create(
                    self.wrap.clone(),
                    "near_withdraw",
                    format!("{{\"amount\":\"{w}\"}}").as_bytes(),
                    NearToken::from_yoctonear(1),
                    Gas::from_tgas(GAS_NEAR_WITHDRAW),
                ));
                report.push((self.wrap.clone(), U128(w)));
            } else {
                withdraw_skipped(self.wrap.as_str(), w, &to, 1);
                keep_out = keep_out.saturating_add(1 + lock_keep(self.wrap.as_str()));
            }
        }
        let items: Vec<(&AccountId, u128, bool)> = tokens
            .iter()
            .enumerate()
            .map(|(i, t)| (t, bal(1 + i as u64, t), !registered(1 + n + i as u64)))
            .filter(|(_, b, _)| *b > 0)
            .collect();
        for register in [false, true] {
            for (t, b, _) in items.iter().filter(|x| x.2 == register) {
                if let Some(p) = withdraw_ft_item(t, *b, &to, register, &holder, &mut budget, &mut keep_out) {
                    finals.push(p);
                    report.push(((*t).clone(), U128(*b)));
                }
            }
        }
        let keep = (keep_out > 0).then_some(U128(keep_out));
        let holder_arg = (!report.is_empty()).then_some(holder);
        let args = serde_json::to_vec(&WithdrawReportArgs { to, items: report, keep, holder: holder_arg })
            .unwrap_or_else(|_| fail("E_JSON"));
        let gas = Gas::from_tgas(GAS_REPORT_CB);
        if finals.is_empty() {
            let p = env::promise_batch_create(&me);
            env::promise_batch_action_function_call_weight(
                p,
                "on_withdraw_all_report",
                &args,
                NearToken::from_yoctonear(0),
                gas,
                GasWeight(0),
            );
        } else {
            let all = env::promise_and(&finals);
            env::promise_then(all, me, "on_withdraw_all_report", &args, NearToken::from_yoctonear(0), gas);
        }
    }

    #[private]
    pub fn on_withdraw_all_report(
        &mut self,
        to: AccountId,
        items: Vec<(AccountId, U128)>,
        keep: Option<U128>,
        holder: Option<String>,
    ) {
        if let Some(h) = holder.as_deref() {
            for (t, _) in &items {
                chain::unlock(t.as_str(), h);
            }
        }
        let results = env::promise_results_count();
        for (i, (t, a)) in items.iter().enumerate() {
            let i = i as u64;
            let ok = i < results && !matches!(env::promise_result_checked(i, 0), Err(PromiseError::Failed));
            withdraw_event(t.as_str(), a.0, &to, ok);
        }
        // native last: everything above the storage stake (incl. the unwrapped wNEAR + freed locks), minus
        // kept deposits and holds; skip during open upgrade marks (WD3) and keep RESERVE while route_live.
        // F1 / INDEP-1: expired routes settle first (their fee leaves before the read). W20: on the gas beyond
        // GAS_OVERHEAD (a transfer schedules no gas)
        self.sweep(10 * TGAS);
        let liq = liquid_balance();
        let keep = keep.map_or(0, |k| k.0);
        if let Some(until) = upgrade::in_flight_until() {
            let avail = liq.saturating_sub(keep).saturating_sub(self.owner_hold());
            withdraw_skipped_until("near", avail, &to, "in_flight", until);
            return;
        }
        let route_live = chain::in_flight_count() > 0;
        let hold = self.withdraw_hold();
        if route_live {
            let avail = liq.saturating_sub(keep).saturating_sub(self.owner_hold());
            let kept = avail.min(RESERVE);
            if kept > 0 {
                env::log_str(&format!(
                    "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_kept\",\"data\":{{\"amount\":\"{kept}\",\"reason\":\"route_live\"}}}}"
                ));
            }
        }
        let native = liq.saturating_sub(keep).saturating_sub(hold);
        if native > 0 {
            Promise::new(to.clone()).transfer(NearToken::from_yoctonear(native)).detach();
        }
        withdraw_event("near", native, &to, true);
    }

    /// v1.3.2: settles a single owner_withdraw / withdraw_to_owner of a token.
    /// wrap: the preceding promise was near_withdraw -> forward the NEAR natively.
    #[private]
    pub fn on_withdraw_one(&mut self, token: AccountId, amount: U128, to: AccountId) {
        let ok = near_sdk::is_promise_success();
        if ok && token == self.wrap {
            Promise::new(to.clone()).transfer(NearToken::from_yoctonear(amount.0)).detach();
        }
        withdraw_event(token.as_str(), amount.0, &to, ok);
    }

    /// v1.7 (WP4, T4; the time-rule decisions of 2026-10-08): the caps apply at once, a raise as a
    /// decrease (`caps_set`). 1.4.3-1.6.0 held a raise for 1 h (OWNERBOUND-001, a Low the audit
    /// accepted: the owner door already sends anywhere at once, so the hour bounded nothing).
    #[payable]
    pub fn owner_set_caps(&mut self, caps: Caps) {
        self.assert_owner();
        self.set_caps(caps);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn set_caps(&mut self, caps: Caps) {
        crate::close::assert_not_closing();
        caps_event("caps_set", &caps);
        self.caps = caps;
    }
}

#[near]
impl TradingAccount {
    /// v1.4.3: the owner's pending cap raise. v1.7 (T4): always None (a raise applies at once;
    /// `migrate` settles one older code left).
    pub fn get_pending_caps(&self) -> Option<PendingCaps> {
        None
    }
}

crate::near_json! {
    #[payable]
    pub fn owner_upgrade(&mut self, code_hash: Base58CryptoHash) {
        self.assert_owner();
        // v1.6 (R2-09): never under an in-flight settle, route or pending order fire
        upgrade::assert_not_in_flight();
        self.upgrade(code_hash);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn upgrade(&mut self, code_hash: Base58CryptoHash) {
        crate::close::assert_not_closing();
        // v1.7 (A-15 / UNR-C-12, plan §5.12 M15): the predecessor door runs the checked batch of
        // the other doors: UseGlobalContract, migrate (all leftover gas, F-02), then
        // on_code_installed, which records `ch` and is the old-code guard (code before 1.6.0 has
        // no on_code_installed and reverts the whole batch, F-04 / V16-16). `sv` is no longer
        // removed: every code this door can install writes it in its own migrate.
        upgrade::guarded_upgrade_batch(code_hash.into());
    }
}

crate::near_json! {
    // ---------------- v1.4 NEAR Intents (docs/intents-spec.md §3) ----------------

    /// Owner: allow a cross-chain withdrawal destination, usable by the device path at once (v1.7,
    /// WP4, D2: 1.4.1-1.6.0 waited DEST_DELAY_NS, 1 h). Returns its id.
    #[payable]
    pub fn owner_add_withdraw_destination(
        &mut self,
        label: String,
        asset: String,
        recipient: String,
        recipient_type: String,
    ) -> u32 {
        self.assert_owner();
        let id = self.add_withdraw_destination(label, asset, recipient, recipient_type);
        platform::controls::carry_from_input();
        id
    }
}

impl TradingAccount {
    pub(crate) fn add_withdraw_destination(
        &mut self,
        label: String,
        asset: String,
        recipient: String,
        recipient_type: String,
    ) -> u32 {
        crate::close::assert_not_closing();
        // v1.7 (WP4, D2.1; the time-rule decisions of 2026-10-08): usable at once
        let active_at = env::block_timestamp();
        let dest = Dest { label, asset, recipient, recipient_type, active_at_ns: U64(active_at) };
        ok(intents::check_dest(&dest));
        let mut d = intents::dests();
        if d.list.len() >= intents::MAX_DESTS {
            fail("E_DEST_LIMIT");
        }
        let id = d.next_id;
        d.next_id = id.checked_add(1).unwrap_or_else(|| fail("E_DEST_LIMIT"));
        // B1-I1: the event carries what was registered (alerting needs no view call).
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"withdraw_destination_added\",\"data\":{{\"dest_id\":{id},\"active_at_ns\":\"{active_at}\",\"label\":{},\"asset\":{},\"recipient\":{},\"recipient_type\":{}}}}}",
            jstr(&dest.label),
            jstr(&dest.asset),
            jstr(&dest.recipient),
            jstr(&dest.recipient_type)
        ));
        d.list.push((id, dest));
        intents::save_dests(&d);
        id
    }
}

crate::near_json! {
    #[payable]
    pub fn owner_remove_withdraw_destination(&mut self, dest_id: u32) {
        self.assert_owner();
        remove_dest(dest_id, "owner");
        platform::controls::carry_from_input();
    }

    /// Device: may only REMOVE a destination (adding is owner-only).
    pub fn remove_withdraw_destination(&mut self, dest_id: u32) {
        self.assert_device();
        crate::close::assert_not_closing();
        // v1.4.3 (SC-2): charged, never refused (a safety action)
        self.charge_device_gas(true);
        remove_dest(dest_id, "device");
    }

    /// Owner: 1Click quote-signing keys (1..=3, `ed25519:<bs58>` 32 bytes), slippage ceiling
    /// (<= 300 bps), the verifier account (default intents.near) and (v1.4.1) the max signed
    /// USD value loss in bps (v1.4.2: default 50, within [30, 300]).
    /// v1.7 (T10, T13): the owner's route terms: the most seconds a 1Click trade quote may be old
    /// (1-300, default 60) and a buy's continuation may follow its funding (60-21,600, default 1,800).
    #[payable]
    pub fn owner_set_route_terms(&mut self, quote_age_s: Option<u32>, cont_max_s: Option<u32>) {
        self.assert_owner();
        self.set_route_terms(quote_age_s, cont_max_s);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn set_route_terms(&mut self, quote_age_s: Option<u32>, cont_max_s: Option<u32>) {
        crate::close::assert_not_closing();
        let (q, c) = chain::set_route_terms(quote_age_s, cont_max_s);
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"route_terms_set\",\"data\":{{\"quote_age_s\":{q},\"cont_max_s\":{c}}}}}"
        ));
    }
}

#[near]
impl TradingAccount {
    /// v1.7 (T10, T13): the route terms in force (seconds).
    pub fn get_route_terms(&self) -> (u32, u32) {
        let (q, c) = chain::route_terms();
        ((q / 1_000_000_000) as u32, (c / 1_000_000_000) as u32)
    }
}

crate::near_json! {
    #[payable]
    pub fn owner_set_oneclick_config(
        &mut self,
        keys: Vec<String>,
        max_slippage_bps: u16,
        intents: Option<AccountId>,
        max_loss_bps: Option<u16>,
    ) {
        self.assert_owner();
        self.set_oneclick_config(keys, max_slippage_bps, intents, max_loss_bps);
        platform::controls::carry_from_input_beside_own_oneclick();
    }
}

impl TradingAccount {
    pub(crate) fn set_oneclick_config(
        &mut self,
        keys: Vec<String>,
        max_slippage_bps: u16,
        intents: Option<AccountId>,
        max_loss_bps: Option<u16>,
    ) {
        crate::close::assert_not_closing();
        let intents =
            intents.unwrap_or_else(|| intents::DEFAULT_INTENTS.parse().unwrap_or_else(|_| fail("E_STATE")));
        let max_loss_bps = max_loss_bps.unwrap_or(intents::DEFAULT_MAX_LOSS_BPS);
        let c = OneClickConfig { keys, max_slippage_bps, intents, max_loss_bps };
        ok(intents::check_config(&c));
        // v1.4.5: `oneclick_config_set{old, new}` (old = null if never set)
        // v1.4.6 (RA5-2): read tolerantly: an unreadable (e.g. v1.4.0-layout) config is reported
        // as null and overwritten; the event never adds a failure mode
        let prev: Option<OneClickConfig> =
            env::storage_read(intents::K_ONECLICK).and_then(|b| near_sdk::borsh::from_slice(&b).ok());
        self.sweep(GAS_OVERHEAD);
        let prev_effective_intents =
            prev.as_ref().map_or_else(|| intents::DEFAULT_INTENTS.to_string(), |p| p.intents.to_string());
        if c.intents.as_str() != prev_effective_intents
            && (chain::intents_routes_live() || upgrade::in_flight())
        {
            fail(chain::E_Q_BUSY);
        }
        let old = serde_json::to_string(&prev).unwrap_or_else(|_| fail("E_JSON"));
        let new = serde_json::to_string(&c).unwrap_or_else(|_| fail("E_JSON"));
        intents::save_oneclick(&c);
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"oneclick_config_set\",\"data\":{{\"old\":{old},\"new\":{new}}}}}"
        ));
    }
}

crate::near_json! {
    /// Owner: daily caps of the cross-chain withdraw window (decision 6). `daily_cap_yocto`:
    /// wNEAR + gas bound (default = trading daily cap). `daily_cap_usd`: v1.4.1, micro-USD of
    /// the signed `amountInUsd` of ALL tokens (v1.4.7: default no cap, was $1,000; the owner
    /// opts in here). Omitted = unchanged.
    #[payable]
    pub fn owner_set_withdraw_cap(&mut self, daily_cap_yocto: Option<U128>, daily_cap_usd: Option<U128>) {
        self.assert_owner();
        self.set_withdraw_cap(daily_cap_yocto, daily_cap_usd);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn set_withdraw_cap(&mut self, daily_cap_yocto: Option<U128>, daily_cap_usd: Option<U128>) {
        crate::close::assert_not_closing();
        // v1.4.5: `withdraw_cap_set{old_*, new_*}`. v1.4.6 (RA5-7): null = never set, for both caps
        // (the yocto cap then follows the trading daily cap; the USD cap is none, v1.4.7)
        let q = |v: Option<u128>| v.map_or("null".to_string(), |x| format!("\"{x}\""));
        let (old_y, old_u) = (intents::withdraw_cap(), intents::withdraw_cap_usd_set());
        if let Some(v) = daily_cap_yocto {
            intents::save_withdraw_cap(v.0);
        }
        if let Some(v) = daily_cap_usd {
            intents::save_withdraw_cap_usd(v.0);
        }
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"withdraw_cap_set\",\"data\":{{\"old_daily_cap_yocto\":{},\"new_daily_cap_yocto\":{},\"old_daily_cap_usd\":{},\"new_daily_cap_usd\":{}}}}}",
            q(old_y),
            q(intents::withdraw_cap()),
            q(old_u),
            q(intents::withdraw_cap_usd_set())
        ));
    }
}

crate::near_json! {
    /// v1.4.1 (B1-L2): pull this account's own balance held INSIDE the verifier (e.g. a 1Click
    /// refund credited in intents.near) back to itself: `ft_withdraw{token, receiver_id: self}`.
    /// Owner (1 yocto) or device; the receiver is always self.
    /// v1.7 (A-03, Q19): `force` first closes the routes that reserve `token` (`abandon_reserving`).
    #[payable]
    pub fn owner_withdraw_from_intents(&mut self, token: AccountId, amount: U128, force: Option<bool>) {
        self.assert_owner();
        self.owner_intents_to_self(token, amount.0, force.unwrap_or(false));
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    /// Owner doors (predecessor and signed): like the device, refused (E_Q_BUSY) for a token a
    /// live route reserves, so the owner can't be led to pull a route's delivery and have its
    /// refund check misread it (escrow released, spend returned). Once the route is stuck
    /// (ROUTE_PENDING_TTL_BLOCKS after a fire whose callback never ran) or expired (F1), it
    /// reserves nothing and the owner recovers freely.
    /// v1.7 (A-03, Q19, §7.1 L9): with `force` the owner is never locked out: the routes that
    /// reserve `token` are closed first, each paying the fee it owes (`abandon_reserving`).
    pub(crate) fn owner_intents_to_self(&mut self, token: AccountId, amount: u128, force: bool) {
        let me = env::current_account_id();
        if token == me || amount == 0 {
            fail("E_BAD_OP");
        }
        let non_wnear = token != self.wrap;
        // W20: on the gas beyond the pull's (plus C-2's storage_deposit when registering non-wNEAR) and GAS_OVERHEAD
        let pull_gas = GAS_INTENTS_TRANSFER + if non_wnear { GAS_FT_STORAGE } else { 0 };
        self.sweep(pull_gas * TGAS + GAS_OVERHEAD);
        if force {
            self.abandon_reserving(&token);
        }
        if chain::intents_token_reserved(&token, &self.wrap) {
            fail("E_Q_BUSY");
        }
        // UNR-E-26: include the +1 yocto for ft_withdraw and guard the non-register path against owner_hold()/RESERVE.
        let hold = self.owner_hold();
        let free = liquid_balance().saturating_sub(hold);
        let register = non_wnear && free > RESERVE + MAX_STORAGE_DEPOSIT;
        if !register {
            if chain::escrow_total() > 0 {
                ok(check_reserve(free, 1));
            } else if free < 1 {
                fail(if hold > 0 { "E_HELD_BALANCE" } else { "E_RESERVE" });
            }
        }
        self.intents_to_self(token, amount, register);
    }

    fn charge_withdraw_gas(&mut self, now: u64) {
        let mut day = intents::withdraw_day();
        day.roll(now);
        let gas_cost = u128::from(env::prepaid_gas().as_gas()).saturating_mul(GAS_PRICE_BOUND);
        let cap = intents::withdraw_cap().unwrap_or(self.caps.daily_cap_yocto.0);
        match day.spent_yocto.checked_add(gas_cost) {
            Some(x) if x <= cap => day.spent_yocto = x,
            _ => fail("E_WITHDRAW_CAP"),
        }
        intents::save_withdraw_day(&day);
    }

    /// v1.7 (C70-41 C-1): convert a token in this account's NEAR Intents balance into native NEAR
    /// via `verifier.mt_transfer` to a signed 1Click quote's INTENTS deposit address.
    fn intents_convert(
        &mut self,
        token_id: String,
        amount: U128,
        signed_quote: String,
        signature: String,
        client_order_id: &str,
        now: u64,
    ) {
        let me = env::current_account_id();
        if amount.0 == 0
            || token_id.len() > 256
            || token_id.chars().any(|c| c == '"' || c == '\\' || c.is_control() || c.is_whitespace())
        {
            fail("E_BAD_OP");
        }
        let nep141 = if let Some(acct) = token_id.strip_prefix("nep141:") {
            let acct: AccountId = acct.parse().unwrap_or_else(|_| fail("E_BAD_OP"));
            if acct == me || acct == self.wrap {
                fail("E_BAD_OP");
            }
            Some(acct)
        } else if let Some(rest) = token_id.strip_prefix("nep245:") {
            if rest.is_empty() {
                fail("E_BAD_OP");
            }
            None
        } else {
            fail("E_BAD_OP");
        };
        if let Some(acct) = nep141 {
            if chain::intents_token_reserved(&acct, &self.wrap) {
                fail("E_Q_BUSY");
            }
        }
        let cfg = intents::effective_oneclick();
        ok(intents::verify_quote_sig(&signed_quote, &signature, &cfg.keys));
        let q = ok(intents::parse_quote(&signed_quote));
        let dest = intents::Dest::near(self.wrap.as_str(), me.as_str());
        let c = ok(intents::check_quote(
            &q,
            &intents::Expect {
                self_id: me.as_str(),
                token: &token_id,
                origin: Some(&token_id),
                refund_type: "INTENTS",
                amount: amount.0,
                dest: &dest,
                max_slippage_bps: cfg.max_slippage_bps,
                max_loss_bps: cfg.max_loss_bps,
                now_ns: now,
            },
        ));
        let addr = c.deposit_address.to_string();
        if intents::is_quote_used(&addr, now) {
            fail("E_QUOTE_REPLAY");
        }
        // UNR-E-14: charge BOTH signed min_amount_out + gas_cost against daily yocto cap AND usd_in_micros against USD cap.
        let mut day = intents::withdraw_day();
        day.roll(now);
        let gas_cost = u128::from(env::prepaid_gas().as_gas()).saturating_mul(GAS_PRICE_BOUND);
        let cap = intents::withdraw_cap().unwrap_or(self.caps.daily_cap_yocto.0);
        let yocto_charge = c.min_amount_out.checked_add(gas_cost);
        match yocto_charge.and_then(|y| day.spent_yocto.checked_add(y)) {
            Some(x) if x <= cap => day.spent_yocto = x,
            _ => fail("E_WITHDRAW_CAP"),
        }
        let usd_cap = intents::withdraw_cap_usd();
        match day.spent_usd.checked_add(c.usd_in_micros) {
            Some(x) if x <= usd_cap => day.spent_usd = x,
            _ => fail("E_WITHDRAW_CAP"),
        }
        intents::save_withdraw_day(&day);
        let keep = c.issued_ns.saturating_add(intents::MAX_QUOTE_AGE_NS + intents::USED_QUOTE_MARGIN_NS);
        ok(intents::mark_quote_used(&addr, keep, now));
        // UNR-E-15: preserve owner_hold() and escrow RESERVE (plus deferred seen_orders STATE delta + 1 yocto).
        if chain::escrow_total() > 0 {
            self.sweep((GAS_PER_ACTION + GAS_MT_TRANSFER) * TGAS + GAS_OVERHEAD);
        }
        let seen_bytes = (4 + client_order_id.len() + 8) as u128;
        let need = seen_bytes.saturating_mul(env::storage_byte_cost().as_yoctonear()).saturating_add(1);
        let free = liquid_balance().saturating_sub(self.owner_hold());
        if chain::escrow_total() > 0 {
            ok(check_reserve(free, need));
        } else if free < need {
            fail("E_RESERVE");
        }
        Promise::new(cfg.intents)
            .function_call(
                "mt_transfer",
                format!(
                    "{{\"receiver_id\":{},\"token_id\":{},\"amount\":\"{}\"}}",
                    jstr(&addr),
                    jstr(&token_id),
                    amount.0
                )
                .into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_MT_TRANSFER),
            )
            .detach();
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"intents_convert\",\"data\":{{\"client_order_id\":{},\"token_id\":{},\"amount\":\"{}\",\"deposit_address\":{}}}}}",
            jstr(client_order_id),
            jstr(&token_id),
            amount.0,
            jstr(&addr)
        ));
    }
}

#[near]
impl TradingAccount {
    /// The tokens of this account's intents balance that live routes reserve now: the device's
    /// and the owner's `withdraw_from_intents` and rescue refuse exactly these (E_Q_BUSY).
    pub fn get_intents_reserved(&self) -> Vec<AccountId> {
        chain::intents_reserved_tokens(&self.wrap)
    }
}

crate::near_json! {
    pub fn withdraw_from_intents(&mut self, token: AccountId, amount: U128) {
        self.assert_device();
        crate::close::assert_not_closing();
        // F1: expired routes are closed first (they reserve nothing). W20: on the gas beyond the pull's and GAS_OVERHEAD
        self.sweep(GAS_INTENTS_TRANSFER * TGAS + GAS_OVERHEAD);
        // V16-07: a Funded intents route's tokens are its own (pulled by its continuation)
        if chain::intents_token_reserved(&token, &self.wrap) {
            fail("E_Q_BUSY");
        }
        // its gas counts toward the withdraw window (gas-burn bound, A1-F1)
        self.charge_withdraw_gas(env::block_timestamp());
        // UNR-E-15: protect owner_hold() and escrow RESERVE on the 1-yocto ft_withdraw.
        let free = liquid_balance().saturating_sub(self.owner_hold());
        if chain::escrow_total() > 0 {
            ok(check_reserve(free, 1));
        } else if free < 1 {
            fail("E_RESERVE");
        }
        self.intents_to_self(token, amount.0, false);
    }

    /// Owner path: fund ANY 1Click INTENTS deposit address (the owner can already withdraw
    /// anywhere). No quote, no caps.
    #[payable]
    pub fn owner_withdraw_via_intents(&mut self, token: AccountId, amount: U128, deposit_address: String) {
        self.assert_owner();
        self.withdraw_via_intents(token, amount, deposit_address);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn withdraw_via_intents(&mut self, token: AccountId, amount: U128, deposit_address: String) {
        // R2-05 (owner doors): checked first, before the deposit address is marked
        chain::assert_free(token.as_str());
        if token == env::current_account_id() || amount.0 == 0 {
            fail("E_BAD_OP");
        }
        if !intents::is_deposit_address(&deposit_address) {
            fail("E_BAD_DEPOSIT_ADDRESS");
        }
        if crate::close::load_close()
            .is_some_and(|cz| cz.phase >= crate::close::ClosePhase::Factory || cz.shell_done)
        {
            fail("E_CLOSING");
        }
        if chain::in_flight_count() > 0 || chain::escrow_total() > 0 {
            self.sweep((GAS_INTENTS_TRANSFER + GAS_CALLBACK + 2 * GAS_PER_ACTION) * TGAS + GAS_OVERHEAD);
        }
        let now = env::block_timestamp();
        // B1-I2: the device path can't fund this address again
        ok(intents::mark_owner_quote(&deposit_address, now.saturating_add(intents::OWNER_ADDR_KEEP_NS), now));
        let hold = self.withdraw_hold();
        if liquid_balance().saturating_sub(hold) < 1 {
            fail(if hold > 0 { "E_HELD_BALANCE" } else { "E_RESERVE" });
        }
        self.send_intents(token, amount.0, verifier(), &deposit_address, "owner", None, 0, 0, 0);
    }
}

crate::near_json! {
    /// Device path (spec §3): funds a 1Click quote ONLY if 1Click signed it, it pays a
    /// registered + active destination, and refunds come back to this account (invariant 11).
    pub fn withdraw_cross_chain(
        &mut self,
        dest_id: u32,
        token: AccountId,
        amount: U128,
        signed_quote: String,
        signature: String,
        client_order_id: String,
        expires_at_ns: U64,
    ) {
        // 1
        self.assert_device();
        crate::close::assert_not_closing_or_abort_locked();
        // R2-05: a token held by an in-flight route / Nearrr buy can't leave meanwhile
        chain::assert_free(token.as_str());
        let now = env::block_timestamp();
        ok(check_expiry(now, expires_at_ns.0));
        ok(self.seen_orders.insert(client_order_id.clone(), expires_at_ns.0, now));
        // v1.6.1: the owner's config, else the compiled-in default (no more E_ONECLICK_UNSET)
        let cfg = intents::effective_oneclick();
        // 2 (v1.6: HOME_DEST = the owner's own home, derived, no delay: spec §5.2)
        let dest = if dest_id == owner::HOME_DEST {
            self.home_dest(&signed_quote)
        } else {
            intents::dests()
                .list
                .into_iter()
                .find(|(i, d)| *i == dest_id && now >= d.active_at_ns.0)
                .map(|(_, d)| d)
                .unwrap_or_else(|| fail("E_DEST_INACTIVE"))
        };
        let me = env::current_account_id();
        if token == me || amount.0 == 0 {
            fail("E_BAD_OP");
        }
        // 3: signature over the exact bytes (never re-canonicalized)
        ok(intents::verify_quote_sig(&signed_quote, &signature, &cfg.keys));
        // 4 (+ v1.4.1 loss bound)
        let q = ok(intents::parse_quote(&signed_quote));
        let c = ok(intents::check_quote(
            &q,
            &intents::Expect {
                self_id: me.as_str(),
                token: token.as_str(),
                origin: None,
                refund_type: "ORIGIN_CHAIN",
                amount: amount.0,
                dest: &dest,
                max_slippage_bps: cfg.max_slippage_bps,
                max_loss_bps: cfg.max_loss_bps,
                now_ns: now,
            },
        ));
        let addr = c.deposit_address.to_string();
        if intents::is_quote_used(&addr, now) {
            fail("E_QUOTE_REPLAY");
        }
        // 5: separate withdraw window: wNEAR amount + the whole prepaid gas (A1-F1 bound), and
        // (v1.4.1, B1-M1) the signed USD value of every token.
        let counted = if token == self.wrap { amount.0 } else { 0 };
        let gas_cost = u128::from(env::prepaid_gas().as_gas()).saturating_mul(GAS_PRICE_BOUND);
        let mut day = intents::withdraw_day();
        day.roll(now);
        let cap = intents::withdraw_cap().unwrap_or(self.caps.daily_cap_yocto.0);
        let spent = ok(add(day.spent_yocto, counted)).checked_add(gas_cost);
        let spent_usd = day.spent_usd.checked_add(c.usd_in_micros);
        match (spent, spent_usd) {
            (Some(y), Some(u)) if y <= cap && u <= intents::withdraw_cap_usd() => {
                day.spent_yocto = y;
                day.spent_usd = u;
            }
            _ => fail("E_WITHDRAW_CAP"),
        }
        intents::save_withdraw_day(&day);
        // v1.7 (C70-42 B5b): escrowed route fees are never free NEAR here either (`free_liquid`)
        ok(check_reserve(free_liquid(), 1));
        // exactly-once: marked only once every check passed (E_QUOTES_FULL at the bound)
        let keep = c.issued_ns.saturating_add(intents::MAX_QUOTE_AGE_NS + intents::USED_QUOTE_MARGIN_NS);
        ok(intents::mark_quote_used(&addr, keep, now));
        // 6
        self.send_intents(
            token,
            amount.0,
            cfg.intents,
            &addr,
            &client_order_id,
            Some(dest_id),
            counted,
            c.usd_in_micros,
            day.start_ns,
        );
    }

    /// Settles an intents funding: `used` as ft_resolve_transfer reports it (0 on failure);
    /// the unused part of the counted amount goes back to the withdraw window.
    #[private]
    pub fn on_intents_sent(
        &mut self,
        client_order_id: String,
        dest_id: Option<u32>,
        token: AccountId,
        amount: U128,
        counted: U128,
        day_start: U64,
        deposit_address: String,
        counted_usd: Option<U128>,
    ) {
        let used = match env::promise_result_checked(0, 128) {
            Err(PromiseError::Failed) => 0,
            Err(_) => amount.0,
            Ok(b) => serde_json::from_slice::<U128>(&b).map_or(amount.0, |u| u.0.min(amount.0)),
        };
        let back = counted.0 - mul_div(counted.0, used, amount.0);
        let usd = counted_usd.map_or(0, |u| u.0);
        let back_usd = usd - mul_div(usd, used, amount.0);
        if back > 0 || back_usd > 0 {
            let mut day = intents::withdraw_day();
            if day.start_ns == day_start.0 {
                day.spent_yocto = day.spent_yocto.saturating_sub(back);
                day.spent_usd = day.spent_usd.saturating_sub(back_usd);
                intents::save_withdraw_day(&day);
            }
        }
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"intents_withdraw\",\"data\":{{\"client_order_id\":{},\"dest_id\":{},\"token\":\"{}\",\"amount\":\"{}\",\"used\":\"{}\",\"deposit_address\":\"{}\"}}}}",
            jstr(&client_order_id),
            dest_id.map_or("null".to_string(), |d| d.to_string()),
            token,
            amount.0,
            used,
            deposit_address
        ));
    }
}

#[near]
impl TradingAccount {
    pub fn get_withdraw_destinations(&self) -> Vec<DestView> {
        let now = env::block_timestamp();
        intents::dests()
            .list
            .into_iter()
            .map(|(id, dest)| DestView { dest_id: id, active: now >= dest.active_at_ns.0, dest })
            .collect()
    }

    /// The owner-set config; null while unset (then the compiled-in default applies, v1.6.1).
    pub fn get_oneclick_config(&self) -> Option<OneClickConfig> {
        intents::oneclick()
    }

    /// v1.6.1: the config `withdraw_cross_chain` and IntentsSwap actually check against, and
    /// whether it is the owner's (`owner_set: true`) or the compiled-in default. v1.7 (WP5 5d):
    /// the platform's (`pc`'s slot) when the owner set none.
    pub fn get_effective_oneclick_config(&self) -> EffectiveOneClick {
        let stored = intents::oneclick();
        EffectiveOneClick {
            owner_set: stored.is_some(),
            config: stored.unwrap_or_else(intents::platform_oneclick),
        }
    }

    /// Current cross-chain withdraw window (the UTC day, v1.4.1) and its caps.
    pub fn get_withdraw_day(&self) -> WithdrawDayView {
        let mut d = intents::withdraw_day();
        d.roll(env::block_timestamp());
        WithdrawDayView {
            start_ns: U64(d.start_ns),
            spent_yocto: U128(d.spent_yocto),
            cap_yocto: U128(intents::withdraw_cap().unwrap_or(self.caps.daily_cap_yocto.0)),
            spent_usd: U128(d.spent_usd),
            cap_usd: U128(intents::withdraw_cap_usd()),
            resets_at_ns: U64(d.start_ns + DAY_NS),
        }
    }
}

crate::near_json! {
    /// v1.4.1: is this 1Click deposit address already funded (replay-marked)?
    pub fn is_deposit_address_used(&self, deposit_address: String) -> bool {
        intents::is_quote_used(&deposit_address, env::block_timestamp())
    }
}

#[near]
impl TradingAccount {
    // ---------------- views ----------------

    pub fn get_config(&self) -> Config {
        Config {
            owner: self.owner.clone(),
            wrap: self.wrap.clone(),
            dex_allowlist: self.dex_allowlist.clone(),
            fee_bps: self.fee.fee_bps,
            fee_recipient: self.fee.fee_recipient.clone(),
            caps: self.caps.clone(),
            version: VERSION.into(),
        }
    }

    /// Current window as `execute` would see it: the UTC day (v1.4.1), resetting at 00:00 UTC.
    pub fn get_day(&self) -> DayView {
        let mut d = self.day.clone();
        roll_day(&mut d, env::block_timestamp());
        DayView {
            start_ns: U64(d.start_ns),
            spent_yocto: U128(d.spent_yocto),
            gas_spent_yocto: U128(day_gas(d.start_ns)),
            resets_at_ns: U64(d.start_ns + DAY_NS),
        }
    }

    /// v1.4.1 (D6): the relayer's weekly allowance (ISO week, Monday 00:00 UTC) and what its
    /// fires were charged this week (sells: max(min_out, floor); buys since v1.4.7: spend + gas,
    /// at least the floor; token -> token since v1.7, C70-57 / weekly-t2t: as a buy). v1.4.8: `allowance_yocto` null = no weekly limit (the default); no
    /// accounting runs then, so `spent_yocto` is not updated.
    pub fn get_relayer_week(&self) -> RelayerWeekView {
        let mut w = relayer_week_state();
        roll_week(&mut w, env::block_timestamp());
        RelayerWeekView {
            start_ns: U64(w.start_ns),
            resets_at_ns: U64(w.start_ns + 7 * DAY_NS),
            spent_yocto: U128(w.spent_yocto),
            allowance_yocto: relayer_allowance().map(U128),
        }
    }
}

crate::near_json! {
    /// v1.4.1 (D6): owner sets the relayer's weekly allowance (yocto per ISO week, see
    /// get_relayer_week). v1.4.8: opt-in; UNLIMITED (u128::MAX) removes it (no weekly limit,
    /// the default).
    #[payable]
    pub fn owner_set_relayer_allowance(&mut self, weekly_yocto: U128) {
        self.assert_owner();
        self.set_relayer_allowance(weekly_yocto);
        platform::controls::carry_from_input();
    }
}

impl TradingAccount {
    pub(crate) fn set_relayer_allowance(&mut self, weekly_yocto: U128) {
        crate::close::assert_not_closing();
        let old = relayer_allowance();
        if weekly_yocto.0 == UNLIMITED {
            env::storage_remove(K_RELAYER_ALLOWANCE);
        } else {
            env::storage_write(K_RELAYER_ALLOWANCE, &weekly_yocto.0.to_le_bytes());
        }
        // v1.4.5: `relayer_allowance_set{old_weekly_yocto, new_weekly_yocto}`; v1.4.8: null = no
        // weekly limit
        let q = |v: Option<u128>| v.map_or("null".to_string(), |x| format!("\"{x}\""));
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"relayer_allowance_set\",\"data\":{{\"old_weekly_yocto\":{},\"new_weekly_yocto\":{}}}}}",
            q(old),
            q(relayer_allowance())
        ));
    }
}

#[near]
impl TradingAccount {
    /// v1.7 (C70-29): one page of the account's orders (live and expired), by ascending order id: the ids
    /// `>= from` (default 0), at most `limit` of them (default and maximum `ORDERS_PAGE_MAX`). Both are
    /// optional JSON fields, so a call with no arguments (every 1.6.0 caller) reads the first page: the whole
    /// list while the account holds at most `ORDERS_PAGE_MAX` orders. The next page starts at the last id
    /// returned + 1 (an id cursor: an order placed or removed between two pages never shifts another out
    /// of the walk); a page shorter than `limit` is the last. A `limit` of 0 or past the maximum, or
    /// unreadable arguments, are refused (`E_BAD_PAGE`), never clamped.
    pub fn get_orders(&self) -> Vec<OrderView> {
        let (from, limit) = match env::input().filter(|i| !i.is_empty()) {
            Some(i) => {
                if !json::syntax_ok(&i) {
                    fail("E_BAD_PAGE");
                }
                let o = json::Obj::open(&i, None).unwrap_or_else(|| fail("E_BAD_PAGE"));
                let from = o
                    .raw_opt("from")
                    .map(|v| serde_json::from_slice::<U64>(v).unwrap_or_else(|_| fail("E_BAD_PAGE")).0);
                let limit = o.opt_u32("limit").unwrap_or_else(|| fail("E_BAD_PAGE"));
                (from, limit)
            }
            None => (None, None),
        };
        let limit = limit.map_or(ORDERS_PAGE_MAX, |l| l as usize);
        if limit == 0 || limit > ORDERS_PAGE_MAX {
            fail("E_BAD_PAGE");
        }
        let from = from.unwrap_or(0);
        let mut ids: Vec<u64> =
            order_index().into_iter().map(|(id, _)| id).filter(|id| *id >= from).collect();
        ids.sort_unstable();
        ids.truncate(limit);
        let ro_ids = chain::route_order_ids();
        ids.into_iter().filter_map(|id| order_view(id, ro_ids.binary_search(&id).is_ok())).collect()
    }
}

crate::near_json! {
    /// v1.7 (C70-28): the order with its side records and revision (`get_orders`' row; 1.6.0 showed
    /// the order alone, whose fields stay where they were).
    pub fn get_order(&self, order_id: U64) -> Option<OrderView> {
        order_view(order_id.0, true)
    }
}

#[near]
impl TradingAccount {
    pub fn get_automation_key(&self) -> Option<PublicKey> {
        self.automation_key()
    }

    /// C1-M1: every key treated as the relayer (current, pending install, awaiting deletion).
    pub fn get_relayer_keys(&self) -> Vec<PublicKey> {
        relayer_keys()
    }
}

crate::near_json! {
    pub fn is_order_seen(&self, id: String) -> bool {
        self.seen_orders.contains(&id, env::block_timestamp())
    }
}

impl TradingAccount {
    // ---------------- internal ----------------

    /// Key paths (device methods and `execute_order`): the call must come from a transaction
    /// this account signed itself with one of its access keys.
    /// v1.4.9 (UNR-A-08): predecessor == self is not enough. A NEP-366 Delegate action signed by
    /// one of our keys yields an inner receipt with predecessor == self, but its signer_id and
    /// signer_account_pk are the OUTER transaction's. So `is_relayer(signer_account_pk)` misread
    /// a delegated automation-key fire as a device fire. The outer signer of a Delegate to this
    /// account is never this account: every key here is a function-call key, and an FC key can
    /// sign only a FunctionCall, never a Delegate action. With signer == self, signer_account_pk
    /// is the access key that signed the call. Fails closed for every delegated key call.
    fn assert_self(&self) {
        let me = env::current_account_id();
        if env::predecessor_account_id() != me {
            fail("E_NOT_SELF");
        }
        if env::signer_account_id() != me {
            fail("E_NOT_SELF_SIGNED");
        }
    }

    /// Device methods: called through a device key (predecessor == self) that is NOT the
    /// automation key (defence in depth; the automation key's method list already excludes them).
    fn assert_device(&self) {
        self.assert_self();
        if is_relayer(&env::signer_account_pk()) {
            fail("E_AUTOMATION_KEY");
        }
    }

    /// Charges `gas` (after `check_caps`/`roll_day` for the current window) to the daily gas
    /// tally; E_CAP_DAILY if spent + gas tally would exceed the daily cap.
    fn charge_gas(&mut self, gas: u64) -> u128 {
        let cost = (gas as u128).saturating_mul(GAS_PRICE_BOUND);
        let total = day_gas(self.day.start_ns).saturating_add(cost);
        if self.day.spent_yocto.saturating_add(total) > self.caps.daily_cap_yocto.0 {
            fail("E_CAP_DAILY");
        }
        save_day_gas(self.day.start_ns, total);
        cost
    }

    /// v1.4.3 (SC-2, invariant 10): charges this call's whole prepaid gas to the daily gas
    /// tally. `always`: safety actions (cancel, lower caps, revoke, remove destination) are
    /// recorded but never refused, so a spent cap can't block them; like failed transactions,
    /// they are bounded by the transaction rate only. Other calls: E_CAP_DAILY past the cap.
    fn charge_device_gas(&mut self, always: bool) {
        roll_day(&mut self.day, env::block_timestamp());
        let gas = env::prepaid_gas().as_gas();
        if always {
            let total =
                day_gas(self.day.start_ns).saturating_add((gas as u128).saturating_mul(GAS_PRICE_BOUND));
            save_day_gas(self.day.start_ns, total);
        } else {
            self.charge_gas(gas);
        }
    }

    fn automation_key(&self) -> Option<PublicKey> {
        env::storage_read(K_AUTOMATION).and_then(|b| near_sdk::borsh::from_slice(&b).ok())
    }

    /// Exact-id venues (Rhea classic / DCL / Plach). v1.5: a ShardsToken entry names a factory,
    /// not a venue, so it never matches here (no ft_transfer_call, storage or order DEX = factory).
    /// v1.6: routing validation context.
    /// v1.7 (WP5 5d): `fee_bps` = the effective fee of this dispatch.
    /// v1.7 (WP5 5e, WP5b): `allow` = the venue table the dispatch reads (its rows and their planning data).
    fn route_env<'a>(
        &'a self,
        me: &'a AccountId,
        now: u64,
        fee_bps: u16,
        allow: &'a dyn venues::Table,
    ) -> chain::Env<'a> {
        chain::Env { me, wrap: &self.wrap, allow, referrer: &self.fee.fee_recipient, fee_bps, now_ns: now }
    }

    /// The effective config read tolerantly (`Dispatch::load_tolerant`): None when a record can't be read. A venue
    /// two overlay rows claim reads as no row there (the venue off), never a panic (WP5b, Q-H).
    pub(crate) fn dispatch_tolerant(&self) -> Option<platform::dispatch::Dispatch> {
        platform::dispatch::Dispatch::load_tolerant(
            &self.dex_allowlist,
            self.fee.fee_bps,
            &self.fee.fee_recipient,
            env::block_timestamp(),
        )
    }

    /// v1.7 (WP5 5e, plan §3.3-§3.4): a callback's send step re-checks its venue against the live
    /// table (`enabled`); off, unreadable or no longer listed = refused, logged `send_refused`,
    /// never a panic. `id` = the settle's client order id or the route id.
    pub(crate) fn send_ok(&self, id: &str, venues: &[&str], step: &str) -> bool {
        let d = platform::dispatch::Dispatch::load_tolerant_venues(
            &self.dex_allowlist,
            self.fee.fee_bps,
            &self.fee.fee_recipient,
            env::block_timestamp(),
        );
        match venues.iter().find(|v| !platform::dispatch::live_enabled(d.as_ref(), v)) {
            None => true,
            Some(v) => {
                env::log_str(&format!(
                    "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"send_refused\",\"data\":{{\"id\":{},\"venue\":{},\"step\":\"{step}\",\"reason\":\"venue_off\"}}}}",
                    jstr(id),
                    jstr(v)
                ));
                false
            }
        }
    }

    /// v1.7 (WP5 5d): the effective config as this call reads it (`pc`, `px`, `po`).
    pub(crate) fn dispatch(&self, now: u64) -> platform::dispatch::Dispatch {
        platform::dispatch::Dispatch::load(
            &self.dex_allowlist,
            self.fee.fee_bps,
            &self.fee.fee_recipient,
            now,
        )
    }

    fn assert_owner(&self) {
        if env::predecessor_account_id() != self.owner {
            fail("E_NOT_OWNER");
        }
        if env::attached_deposit() != NearToken::from_yoctonear(1) {
            fail("E_ONE_YOCTO");
        }
        // v1.6 (V16-03): "my original key leaked" closes the predecessor door too: that key also
        // controls the owner-id NEAR account. Only a signer-kind owner with an auth key can turn
        // it off (a named owner always passes); the owner then acts through its auth keys.
        // Stage B (F1): when hybrid PQ is enabled on a signer-kind account, the predecessor wallet
        // door cannot bypass ML-DSA-65 verification (named NEAR accounts keep their wallet root).
        let auth = owner::owner_auth(&self.owner);
        if !auth.implicit_enabled {
            fail("E_IMPLICIT_OFF");
        }
        if owner::hybrid_auth() && auth.kind.is_signer() {
            fail(owner_auth::E_HYBRID_REQUIRED);
        }
    }

    /// v1.4: `token.ft_transfer_call{receiver_id: verifier, amount, msg: deposit_address}`
    /// (1 yocto) then `on_intents_sent`.
    #[allow(clippy::too_many_arguments)]
    fn send_intents(
        &self,
        token: AccountId,
        amount: u128,
        verifier: AccountId,
        deposit_address: &str,
        client_order_id: &str,
        dest_id: Option<u32>,
        counted: u128,
        counted_usd: u128,
        day_start: u64,
    ) {
        if token == env::current_account_id() || amount == 0 {
            fail("E_BAD_OP");
        }
        let p = env::promise_create(
            token.clone(),
            "ft_transfer_call",
            format!(
                "{{\"receiver_id\":\"{verifier}\",\"amount\":\"{amount}\",\"msg\":\"{deposit_address}\"}}"
            )
            .as_bytes(),
            NearToken::from_yoctonear(1),
            Gas::from_tgas(GAS_INTENTS_TRANSFER),
        );
        env::promise_then(
            p,
            env::current_account_id(),
            "on_intents_sent",
            format!(
                "{{\"client_order_id\":{},\"dest_id\":{},\"token\":\"{token}\",\"amount\":\"{amount}\",\"counted\":\"{counted}\",\"day_start\":\"{day_start}\",\"deposit_address\":\"{deposit_address}\",\"counted_usd\":\"{counted_usd}\"}}",
                jstr(client_order_id),
                dest_id.map_or("null".to_string(), |d| d.to_string()),
            )
            .as_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_CALLBACK),
        );
    }

    /// v1.4.1: `verifier.ft_withdraw{token, receiver_id: self, amount}` (1 yocto).
    /// v1.7 (C70-41 C-2): when `register`, chains `token.storage_deposit{registration_only}` before `ft_withdraw`.
    fn intents_to_self(&self, token: AccountId, amount: u128, register: bool) {
        let me = env::current_account_id();
        if token == me || amount == 0 {
            fail("E_BAD_OP");
        }
        let args = format!("{{\"token\":\"{token}\",\"receiver_id\":\"{me}\",\"amount\":\"{amount}\"}}").into_bytes();
        if register {
            let p = env::promise_create(
                token.clone(),
                "storage_deposit",
                format!("{{\"account_id\":\"{me}\",\"registration_only\":true}}").as_bytes(),
                NearToken::from_yoctonear(MAX_STORAGE_DEPOSIT),
                Gas::from_tgas(GAS_FT_STORAGE),
            );
            env::promise_then(
                p,
                verifier(),
                "ft_withdraw",
                &args,
                NearToken::from_yoctonear(1),
                Gas::from_tgas(GAS_INTENTS_TRANSFER),
            );
        } else {
            Promise::new(verifier())
                .function_call(
                    "ft_withdraw",
                    args,
                    NearToken::from_yoctonear(1),
                    Gas::from_tgas(GAS_INTENTS_TRANSFER),
                )
                .detach();
        }
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"intents_withdraw_to_self\",\"data\":{{\"token\":\"{token}\",\"amount\":\"{amount}\"}}}}"
        ));
    }

    fn send(&self, token: Option<AccountId>, amount: u128, to: AccountId, keep_reserve: bool) {
        match token {
            None => {
                // F1 / INDEP-1: expired routes settle first (their fee leaves before the read). W20: on the gas
                // beyond GAS_OVERHEAD (a transfer schedules no gas)
                self.sweep(GAS_OVERHEAD);
                // v1.6: escrowed route fees (plus RESERVE when escrow > 0) and signed-path state reserve stay kept
                let hold = if keep_reserve { self.owner_hold() } else { self.withdraw_hold() };
                let free = liquid_balance().saturating_sub(hold);
                if keep_reserve {
                    ok(check_reserve(free, amount));
                } else if amount > free && hold > 0 {
                    fail("E_HELD_BALANCE");
                }
                // every native owner outflow is reported, as the token and withdraw_all paths are
                withdraw_event("near", amount, &to, true);
                Promise::new(to).transfer(NearToken::from_yoctonear(amount)).detach();
            }
            Some(t) => {
                let me = env::current_account_id();
                if t == me {
                    fail("E_BAD_OP");
                }
                // R2-05: every door that sends a token here (owner_withdraw, withdraw_home, rescue,
                // withdraw_to_owner) is refused while the token is locked
                chain::assert_free(t.as_str());
                let need = if t == self.wrap { 1 } else { MAX_STORAGE_DEPOSIT + 1 };
                if need > 1 {
                    self.sweep((GAS_FT_STORAGE + GAS_FT_SEND + GAS_WITHDRAW_CB) * TGAS + GAS_OVERHEAD);
                }
                let hold = if keep_reserve { self.owner_hold() } else { self.withdraw_hold() };
                let free = liquid_balance().saturating_sub(hold);
                if keep_reserve {
                    ok(check_reserve(free, need));
                } else if need > free && hold > 0 {
                    fail("E_HELD_BALANCE");
                }
                // v1.3.2: wNEAR is unwrapped and sent as NEAR (destinations are often not
                // registered on wrap); other tokens: register `to` (registration_only; excess
                // refunded to us) then ft_transfer. Result reported as an `owner_withdraw` event.
                let last = if t == self.wrap {
                    env::promise_create(
                        t.clone(),
                        "near_withdraw",
                        format!("{{\"amount\":\"{amount}\"}}").as_bytes(),
                        NearToken::from_yoctonear(1),
                        Gas::from_tgas(GAS_NEAR_WITHDRAW),
                    )
                } else {
                    ft_to(&t, amount, &to, true)
                };
                let args = format!("{{\"token\":\"{}\",\"amount\":\"{}\",\"to\":\"{}\"}}", t, amount, to);
                env::promise_then(
                    last,
                    me,
                    "on_withdraw_one",
                    args.as_bytes(),
                    NearToken::from_yoctonear(0),
                    Gas::from_tgas(GAS_WITHDRAW_CB),
                );
            }
        }
    }
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct DayView {
    pub start_ns: U64,
    pub spent_yocto: U128,
    /// v1.2.1: attached gas x GAS_PRICE_BOUND charged in this window (also bounded by the
    /// daily cap: spent + gas_spent <= daily_cap).
    pub gas_spent_yocto: U128,
    /// v1.4.1: next 00:00 UTC.
    pub resets_at_ns: U64,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct RelayerWeekView {
    pub start_ns: U64,
    pub resets_at_ns: U64,
    pub spent_yocto: U128,
    /// v1.4.8: null = no weekly limit
    pub allowance_yocto: Option<U128>,
}

/// v1.4.3 (OWNERBOUND-001): an owner cap raise, active at `active_at_ns`.
#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Serialize, Clone, Debug, PartialEq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct PendingCaps {
    pub caps: Caps,
    pub active_at_ns: U64,
}

pub(crate) const K_PENDING_CAPS: &[u8] = b"cp";
/// v1.4.4 (SC-8): the automation key whose install is in flight (until on_automation_set).
pub(crate) const K_INSTALLING: &[u8] = b"ai";
/// v1.4.5: caps in force when the pending raise was requested.
pub(crate) const K_PENDING_BASE: &[u8] = b"cb";

/// R2-05 (owner doors): E_Q_BUSY while wNEAR or any listed token is locked (`chain::assert_free`:
/// a Nearrr buy's output token until its settle, or a route's Q). A locked token can't leave
/// through an owner withdraw, or the owner could empty it mid-settle and make a fill read as the
/// pad's refund (fee 0). Every lock expires after `chain::LOCK_TTL_BLOCKS` (300 blocks), so owner
/// recovery waits seconds normally and at most ~3 minutes (300 blocks); other tokens and NEAR are unaffected.
/// The kind of an exact-id venue row (a factory entry is never a venue itself). v1.7 (WP5 5e): over
/// the rows the caller plans against (`Dispatch::allow`, `dispatch_tolerant`, `dispatch::Lenient`).
fn kind_in(allow: &dyn venues::Table, id: &AccountId) -> Option<DexKind> {
    allow
        .hits(id)
        .iter()
        .map(|h| &h.dex)
        .find(|d| &d.id == id && !venues::is_factory_entry(d.kind))
        .map(|d| d.kind)
}

/// `place_order`'s rule for one order venue (and `UpdateOrder`'s, C70-28): an orderable curve venue
/// (a TokenCurve token, an exact factory / exchange id), else a DEX entry or a Shards token.
pub(crate) fn order_dex(allow: &dyn venues::Table, x: &AccountId) -> bool {
    match venues::order_venue(allow, x) {
        Some(orderable) => orderable,
        None => kind_in(allow, x).is_some() || shards_in(allow, x),
    }
}

fn assert_kind(allow: &dyn venues::Table, id: &AccountId, kind: DexKind) {
    if kind_in(allow, id) != Some(kind) {
        fail("E_BAD_DEX");
    }
}

/// v1.5: `token` is a Shards token under a ShardsToken factory row.
fn shards_in(allow: &dyn venues::Table, token: &AccountId) -> bool {
    allow
        .hits(token)
        .iter()
        .any(|h| h.dex.kind == DexKind::ShardsToken && msg::shards_token_of(&h.dex.id, token))
}

fn assert_shards(allow: &dyn venues::Table, token: &AccountId) {
    if !shards_in(allow, token) {
        fail("E_BAD_DEX");
    }
}

fn pending_caps() -> Option<PendingCaps> {
    env::storage_read(K_PENDING_CAPS)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
}

/// Drops a raise older code left pending whose base is gone or differs (`caps_raise_cancelled{by}`,
/// v1.7: from `migrate` only).
fn cancel_caps_raise(by: &str) {
    env::storage_remove(K_PENDING_BASE);
    if env::storage_remove(K_PENDING_CAPS) {
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"caps_raise_cancelled\",\"data\":{{\"by\":\"{by}\"}}}}"
        ));
    }
}

/// `caps_set` / `caps_raised` (v1.7: `caps_raise_pending` is gone, a raise applies at once).
fn caps_event(name: &str, c: &Caps) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{{\"max_trade_yocto\":\"{}\",\"daily_cap_yocto\":\"{}\"}}}}",
        c.max_trade_yocto.0, c.daily_cap_yocto.0
    ));
}

/// v1.4.3 (SC-3): one init registration outcome.
#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Serialize, Clone, Debug, PartialEq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct InitRegistration {
    pub target: AccountId,
    pub ok: bool,
}

#[derive(Serialize)]
#[serde(crate = "near_sdk::serde")]
struct InitRegArgs {
    targets: Vec<AccountId>,
}

pub(crate) const K_INIT_REG: &[u8] = b"ir";
/// Static gas of on_init_registered (it also gets init's unused gas, weight 1).
/// `on_init_registered`'s own burn (measured as `BURN_AUTOMATION_CB`) and its floor (weight 1: a
/// caller's spare gas goes to it too). v1.7 (WP10): was 3 TGas, below loading alone past ~2.7 MB. (B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table):
/// 2 -> 3 from 3.447 TGas at 2.0 MB at creation (its only state; tests/tests/v170_gas_key.rs).
const BURN_INIT_REG_CB: u64 = 3 * TGAS;
const GAS_INIT_REG_CB: u64 = cb_gas(BURN_INIT_REG_CB + CB_MARGIN);

/// v1.4.3 (ORDER-001): what the swap promise's result can prove about a refund.
#[derive(Clone, Copy, PartialEq)]
enum SwapProof {
    /// ft_transfer_call on wrap.near (trusted resolve)
    Wrap,
    /// ft_transfer_call on any other token
    Token,
    /// Plach deposit_near (refund = failed receipt only)
    PlachNear,
    /// v1.5: Shards `sell_exact_in` (refund = failed receipt only; settled via on_shards_sold)
    ShardsSell,
    /// v1.6: payable curve buy (refund = failed receipt; fee on the measured refund)
    CurveNear,
    /// v1.6: direct curve sell (refund = failed receipt; fee on the measured payout)
    CurveOut,
}

impl SwapProof {
    /// v1.6: a Chain's leg-1 proof (routing: a failed leg 1 is a normal failed swap).
    fn of_leg(p: &str) -> Self {
        match p {
            "wrap" => SwapProof::Wrap,
            "token" => SwapProof::Token,
            "plach_near" => SwapProof::PlachNear,
            "curve_near" => SwapProof::CurveNear,
            _ => SwapProof::CurveOut,
        }
    }

    /// v1.6: a curve plan's settle kind (Wrap / Token keep today's on_swap_settled rules).
    fn from_curve(s: venues::Settle) -> Self {
        match s {
            venues::Settle::Wrap => SwapProof::Wrap,
            venues::Settle::Token => SwapProof::Token,
            venues::Settle::NearIn => SwapProof::CurveNear,
            // Out and any later measured kind (refund = failed receipt only)
            _ => SwapProof::CurveOut,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            SwapProof::Wrap => "wrap",
            SwapProof::Token => "token",
            SwapProof::PlachNear => "plach_near",
            SwapProof::ShardsSell => "shards_sell",
            SwapProof::CurveNear => "curve_near",
            SwapProof::CurveOut => "curve_out",
        }
    }
}

/// v1.6.1: a sell's fee hop (`SettleArgs.fee_hop`): what its proceeds are paid in, so what the hop
/// may collect the fee from. `Native`: native NEAR that arrives (never an unwrap). `Wnear`: also
/// exactly the fee, unwrapped from the wNEAR this sell paid in (`msg::pays_wnear`, a wNEAR curve
/// payout, Kelytra). Neither is ever paid from escrowed NEAR.
#[near(serializers = [borsh, json])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeeHop {
    Native,
    Wnear,
}

/// Arguments of the swap settlement (`on_swap_settled`'s, as JSON), v1.5 also carried by the
/// Shards sell chain.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug)]
pub struct SettleArgs {
    pub client_order_id: String,
    pub amount: U128,
    pub counted: U128,
    pub fee: U128,
    pub day_start: U64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<U64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relayer_week: Option<U64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relayer_counted: Option<U128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relayer_gas: Option<U128>,
    /// v1.7 (WP5 5e, plan §3.5 `fee`): the dispatch's effective fee, frozen for the settles that
    /// charge on a measured output (a Shards sell, a curve NEAR / wNEAR payout, a Kelytra sell, an
    /// IntentsSell pull). Absent in a 1.6.0 receipt: STATE's fee, as 1.6.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_bps: Option<u16>,
    /// v1.7 (WP1, plan §5.14 design 10): a relayer fire whose trade call sent native NEAR outside
    /// wrap.near (a payable pad, Plach `deposit_near`, such a Chain leg 1): its reopen counts toward
    /// `max_unproven_reopens`. Absent = no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_trade: Option<bool>,
    /// v1.7 (WP1, O-03): `ORDER_REDUCE` was off at this fire: a partial fill consumes the order as
    /// 1.6.0 did. Absent (a 1.6.0 receipt included) = a partial fill reduces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_reduce: Option<bool>,
    /// v1.7 (WP6, W-01 U1): the NEAR this execute wrapped for a wNEAR-paid swap (Σ `NearDeposit`),
    /// when `AUTO_UNWRAP` was on at the entry: the most the settle turns back into NEAR
    /// (unwrap.rs). Absent in a 1.6.0 receipt and for every other shape: nothing is unwrapped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrapped: Option<U128>,
    /// v1.7 (WP6, W-01 W2): the wrap landed in an earlier receipt than the swap (a tax-gated
    /// fire, a Chain's leg 1, an IntentsSwap's funding): a Failed swap left it as wNEAR too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap_separate: Option<bool>,
    /// v1.6.1: a sell whose fee this account's NEAR could not pay at the execute: its settle
    /// callbacks carry GAS_FEE_HOP more, and finish_settle may collect the fee from the proceeds
    /// (`on_sell_fee`), which are paid in what this says. Absent (pre-1.6.1 in-flight callbacks,
    /// every other trade) = no hop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_hop: Option<FeeHop>,
    /// v1.7 (C70-83): the gas an order fire needs (`run`'s minimum budget for its ops + the fee hop +
    /// GAS_OVERHEAD; never its prepaid gas nor U1's prepaid-optional unwrap budget), what the dust floor
    /// measures a partial fill's remainder against
    /// (`fires::reduce`). Absent in a 1.6.0 receipt: no floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_gas: Option<U64>,
    /// C70-58: the name of the window this fire's mark is in (`upgrade::mark_in_flight`); the settle takes it out.
    /// Absent in a 1.6.0 receipt, whose mark is a height only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<U64>,
    /// v1.7 (C70-40): the builder this settle pays (`builder.rs`): its account, its effective `f` and the most it
    /// may charge. Absent in a 1.6.0 receipt and for a trade without one: nothing is charged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder: Option<builder::SettleBuilder>,
    /// v1.7 (C70-35, owner Q9): a sell whose venue pays wNEAR (`Settle::pays_wnear_out`), with `AUTO_UNWRAP` on at
    /// the entry: the wNEAR this sell credited that the settle still unwraps (unwrap.rs, the sell rule). `run` sets
    /// it to 0; the venue's payout callback writes the credit; a fee hop that unwrapped the fee from it takes the fee
    /// off. Its gas rides every callback of the settle (`hop_tgas`). Absent in a 1.6.0 receipt and for every other
    /// trade: nothing is unwrapped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unwrap_out: Option<U128>,
    /// v1.7 (C70-42 slice B, B4; CTO Q6): a route's settle. Its `FeeHop::Wnear` hop unwraps the fee only from the
    /// route's measured credit (`unwrap_out` >= the fee), never from wNEAR the account held before: a mixed last layer
    /// whose wNEAR leg underfilled pays the fee in NEAR or skips it (`on_sell_fee_final`). Absent for every other
    /// settle (a lone wNEAR-paid sell's hop is backed by its min_out, as before).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<bool>,
    /// v1.7 (UNR-D-12): whether to unwrap remaining wNEAR proceeds at `settle_fee` (absent/None = true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_unwrap: Option<bool>,
}

#[near(serializers = [borsh])]
pub enum DclGate {
    Ft {
        call: venues::tax::GatedCall,
        dex: AccountId,
        tax_gate: Option<venues::tax::Gate>,
        settle: String,
        tail_gas: U64,
        out_token: Option<AccountId>,
    },
    Chain {
        chain: Box<chain::Chain>,
        settle: String,
        tax_gate: Option<venues::tax::Gate>,
        start_gas: U64,
        venues: Vec<venues::Frozen>,
        skip: Vec<AccountId>,
        native_out: U128,
        out_tokens: Vec<AccountId>,
    },
    Route {
        route: Box<chain::route::RouteOp>,
        settle: String,
        tax_gate: Option<venues::tax::Gate>,
        extra_dexes: Vec<String>,
        dispatch_gas: U64,
        venues: Vec<venues::Frozen>,
        skip: Vec<AccountId>,
        native_out: U128,
        base: U128,
        u1_tail: U64,
        lg: Vec<u64>,
        rates: Vec<Option<chain::ChainRate>>,
        rebases: u64,
        l0_dexes: Vec<String>,
    },
}

pub(crate) fn is_storage_registered(r: Result<Vec<u8>, near_sdk::PromiseError>) -> bool {
    match r {
        Ok(b) => {
            b.trim_ascii_start().starts_with(b"{")
                && near_sdk::serde_json::from_slice::<near_sdk::serde::de::IgnoredAny>(&b).is_ok()
        }
        Err(_) => false,
    }
}

impl SettleArgs {
    /// The fee bps this settle charges a measured output at (`fee_bps`, else STATE's).
    pub fn bps(&self, state_fee: u16) -> u16 {
        self.fee_bps.unwrap_or(state_fee)
    }
    /// v1.6.1: the TGas each callback of this settle adds for the fee hop (0 without one). v1.7 (C70-40): and
    /// for the builder's transfer (`builder_tgas`).
    pub fn hop_tgas(&self) -> u64 {
        let hop = if self.fee_hop.is_some() { GAS_FEE_HOP } else { 0 };
        hop + self.tail_tgas()
    }
    /// v1.7 (C70-35): what the callback that settles carries beyond its own budget, also at the end of a fee hop: the
    /// builder's transfer and a wNEAR-paid sell's unwrap (`unwrap_out` when `auto_unwrap` is enabled).
    pub fn tail_tgas(&self) -> u64 {
        let u = if self.unwrap_out.is_some() && self.auto_unwrap.unwrap_or(true) {
            unwrap::SELL_UNWRAP_TGAS
        } else {
            0
        };
        self.builder_tgas() + u
    }
    /// v1.7 (C70-40): the TGas a settle callback adds for the builder's transfer (0 without a builder).
    pub fn builder_tgas(&self) -> u64 {
        if self.builder.is_some() {
            builder::GAS_BUILDER
        } else {
            0
        }
    }
}

/// v1.6.1: `liquid - fee` stays at or above `floor` (with floor = RESERVE: check_reserve).
fn fee_fits(liquid: u128, fee: u128, floor: u128) -> bool {
    liquid.checked_sub(fee).is_some_and(|left| left >= floor)
}

/// v1.6.1: the arguments of `on_sell_fee` / `on_sell_fee_final` (Borsh).
fn sell_fee_args(settle: SettleArgs, used: u128, charged: u128, liquid: u128, bc: u128) -> Vec<u8> {
    near_sdk::borsh::to_vec(&(settle, U128(used), U128(charged), U128(liquid), (bc > 0).then_some(U128(bc))))
        .unwrap_or_else(|_| fail("E_STATE"))
}

#[derive(Serialize)]
#[serde(crate = "near_sdk::serde")]
struct ShardsSettleArgs {
    settle: SettleArgs,
    credit: U128,
    liquid_before: U128,
}

/// v1.5: `deadline_ns` of a Shards trade: the latest a device `execute` may be valid.
fn shards_deadline(now: u64) -> u64 {
    now.saturating_add(MAX_EXPIRY_AHEAD_NS)
}

/// (order id, order, relayer fire: (ISO week start, counted min_out)).
/// v1.4.7: an automation key installed at account creation (`init`, from the factory).
#[near(serializers = [json])]
#[derive(Clone, Debug)]
pub struct AutomationInit {
    pub public_key: PublicKey,
    /// gas allowance of the key (>= MIN_AUTOMATION_ALLOWANCE)
    pub allowance: U128,
    /// weekly relayer allowance; v1.4.8: None (or UNLIMITED) = no weekly limit (was 10 NEAR)
    pub weekly_yocto: Option<U128>,
    /// v1.7 (WP10): nonce lanes of a NEP-611 gas key (then `allowance` is unused); None = a plain key
    #[serde(default)]
    pub lanes: Option<u32>,
}

/// v1.4.7: "no cap". Caps are plain u128 and every cap sum is checked or saturating, so
/// u128::MAX is a safe sentinel: `spent + x > UNLIMITED` is never true (checked_add fails
/// closed on the impossible overflow). The factory uses it when no caps are passed.
pub const UNLIMITED: u128 = u128::MAX;

/// v1.4.7: + whether it is a relayer BUY (weekly charge made in `run`); v1.7 (weekly-t2t): or a
/// relayer token -> token fire, charged the same way.
type OrderRun = (u64, Order, Option<(u64, u128)>, bool);

// v1.4.1 (D6) relayer weekly allowance, raw keys outside STATE
pub(crate) const K_RELAYER_WEEK: &[u8] = b"rw";
pub(crate) const K_RELAYER_ALLOWANCE: &[u8] = b"ra";
/// C1-L3: with an owner-set allowance, each relayer fire costs at least allowance / 20, and
/// (v1.4.8, RA7-1) a failed fire keeps that floor charged: <= 20 fires per week, failures
/// included. v1.4.8: there is no default allowance (was 10 NEAR).
pub const MAX_RELAYER_FIRES_PER_WEEK: u128 = 20;
pub(crate) const K_RELAYER_KEYS: &[u8] = b"ar";
pub const MAX_RELAYER_KEYS: usize = 8;
/// v1.7 (WP10): `on_relayer_key_deleted` / `_cleared`'s own burn (measured as above) and budget. C70-25 n2: 4 TGas
/// (was 3), measured 3.96 at 1,024 orders and 256 seen ids. (B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table): 4 -> 9 from 6.141 TGas at 2.0 MB.
const BURN_RELAYER_DELETE_CB: u64 = 9 * TGAS;
const GAS_RELAYER_DELETE_CB: u64 = cb_gas(BURN_RELAYER_DELETE_CB + CB_MARGIN);

/// C1-M1: the relayer role set. Legacy (<= v1.4.1) state: just the stored automation key.
fn relayer_keys() -> Vec<PublicKey> {
    match env::storage_read(K_RELAYER_KEYS) {
        Some(b) => near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")),
        None => env::storage_read(K_AUTOMATION)
            .and_then(|b| near_sdk::borsh::from_slice::<PublicKey>(&b).ok())
            .into_iter()
            .collect(),
    }
}

/// The relayer role set read without a panic (a sync callback, the allocation): an unreadable
/// set reads as empty (5d2: `rl` seeding is best effort, never a reason to fail).
pub(crate) fn relayer_keys_or_empty() -> Vec<PublicKey> {
    match env::storage_read(K_RELAYER_KEYS) {
        Some(b) => near_sdk::borsh::from_slice(&b).unwrap_or_default(),
        None => env::storage_read(K_AUTOMATION)
            .and_then(|b| near_sdk::borsh::from_slice::<PublicKey>(&b).ok())
            .into_iter()
            .collect(),
    }
}

pub(crate) fn save_relayer_keys(v: &[PublicKey]) {
    env::storage_write(K_RELAYER_KEYS, &near_sdk::borsh::to_vec(v).unwrap_or_else(|_| fail("E_STATE")));
}

fn is_relayer(pk: &PublicKey) -> bool {
    relayer_keys().contains(pk)
}

/// Adds `pk`; true if it was not a member. E_AUTOMATION_BUSY past MAX_RELAYER_KEYS.
fn relayer_role_add(pk: &PublicKey) -> bool {
    let mut v = relayer_keys();
    if v.contains(pk) {
        save_relayer_keys(&v); // materialize a legacy set
        return false;
    }
    // v1.7 (WP10): retired keys have their own cap (automation::MAX_RETIRED), dead keys none (each
    // cost a stranger > 1 N): only live keys count here, so they can't block an install
    let rl = platform::roles::load_rl();
    let dead = platform::roles::F_RETIRED | platform::roles::F_DEAD;
    if v.iter().filter(|k| rl.flags(k) & dead == 0).count() >= MAX_RELAYER_KEYS {
        fail("E_AUTOMATION_BUSY");
    }
    v.push(pk.clone());
    save_relayer_keys(&v);
    true
}

/// Callback/migrate-safe add (never panics): makes `pk` a member and materializes the set.
fn relayer_role_ensure(pk: &PublicKey) {
    let mut v = relayer_keys();
    if !v.contains(pk) {
        v.push(pk.clone());
    }
    save_relayer_keys(&v);
}

fn relayer_role_remove(pk: &PublicKey) {
    let mut v = relayer_keys();
    v.retain(|k| k != pk);
    save_relayer_keys(&v);
}

/// DeleteKey(pk) then on_relayer_key_deleted (pk leaves the role set only once confirmed).
fn retire_relayer_key(pk: PublicKey) {
    let me = env::current_account_id();
    Promise::new(me.clone())
        .delete_key(pk.clone())
        .then(Promise::new(me).function_call(
            "on_relayer_key_deleted",
            format!("{{\"public_key\":{}}}", jstr(&String::from(&pk))).into_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_gas(GAS_RELAYER_DELETE_CB),
        ))
        .detach();
}

/// v1.4.8: the owner-set weekly relayer allowance; None = no weekly limit (nothing stored, the
/// default; a stored UNLIMITED, possible under v1.4.7, counts as none too).
fn relayer_allowance() -> Option<u128> {
    env::storage_read(K_RELAYER_ALLOWANCE)
        .and_then(|b| b.try_into().ok().map(u128::from_le_bytes))
        .filter(|&a| a != UNLIMITED)
}

fn relayer_week_state() -> Day {
    env::storage_read(K_RELAYER_WEEK)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or(Day { start_ns: 0, spent_yocto: 0 })
}

fn save_relayer_week(w: &Day) {
    env::storage_write(K_RELAYER_WEEK, &near_sdk::borsh::to_vec(w).unwrap_or_else(|_| fail("E_STATE")));
}

fn roll_week(w: &mut Day, now: u64) {
    let start = iso_week_start(now);
    if w.start_ns != start {
        *w = Day { start_ns: start, spent_yocto: 0 };
    }
}

pub(crate) const TGAS: u64 = 1_000_000_000_000;
/// v1.4: ft_transfer_call into the intents verifier (its ft_on_transfer + our resolve).
pub(crate) const GAS_INTENTS_TRANSFER: u64 = 50;
/// v1.7 (C70-41 C-1, Rule 8): `verifier.mt_transfer` in `intents_convert` (`<= 12` so `28 + 5 + GAS_MT_TRANSFER <= 45` TGas).
pub const GAS_MT_TRANSFER: u64 = 12;

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct DestView {
    pub dest_id: u32,
    pub active: bool,
    #[serde(flatten)]
    pub dest: Dest,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct AutomationKeyView {
    pub public_key: PublicKey,
    pub flags: u8,
    pub lanes: Option<u32>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct AutomationView {
    pub current: Option<PublicKey>,
    pub installing: Option<PublicKey>,
    pub keys: Vec<AutomationKeyView>,
}

/// v1.6.1: `get_effective_oneclick_config`.
#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct EffectiveOneClick {
    pub config: OneClickConfig,
    /// false = the compiled-in default (`intents::default_oneclick`)
    pub owner_set: bool,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct WithdrawDayView {
    pub start_ns: U64,
    pub spent_yocto: U128,
    pub cap_yocto: U128,
    /// v1.4.1: micro-USD (signed amountInUsd, all tokens).
    pub spent_usd: U128,
    pub cap_usd: U128,
    /// v1.4.1: next 00:00 UTC.
    pub resets_at_ns: U64,
}

/// `on_key_added` / `on_key_removed`'s own burn and floor (weight 1), as `GAS_INIT_REG_CB` (was 3 TGas). C70-25
/// n2: 4 TGas (was 2), measured 3.41 at 1,024 orders and 256 seen ids. (B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table): 4 -> 9 from 6.275 TGas
/// at 2.0 MB (on_key_added's replace path; on_key_removed 5.580).
const BURN_KEY_CB: u64 = 9 * TGAS;
const GAS_KEY_CB: u64 = cb_gas(BURN_KEY_CB + CB_MARGIN);
/// v1.7 (C70-42 B2, CTO 26 Nov: no short callback): `on_key_added`'s static gas covers its own budget and, on a key
/// that already existed, the replace it schedules: the batch's two actions (GAS_PER_ACTION each) and
/// `on_key_replaced`'s own GAS_KEY_CB (it had 1 TGas + leftover, under its 5.585 TGas burn at 2.0 MB and 256 seen
/// ids).
const GAS_KEY_ADDED_CB: u64 = 2 * GAS_KEY_CB + 2 * GAS_PER_ACTION * TGAS;
/// v1.7 (WP6s, C70-87): `on_keys_switched` / `on_keys_replaced`'s own burn per key, on top of BURN_KEY_CB (the
/// one-key callback's measured burn). Set by the 2x rule from the sandbox (contracts/tests/tests/v170_switch.rs
/// `wp6s_sandbox_gas_at_the_bound`: both doors, 1,024 orders, 256 seen ids, loading at 2.0 MB, 8 + 24 and 32 + 0 with
/// every add listed): the largest need is 0.202 TGas per key (`on_keys_switched`, 32 listed adds, predecessor door;
/// signed 0.187), so 0.25.
const BURN_SWITCH_PER_KEY: u64 = TGAS / 4;
/// One replace receipt (a listed key's own DeleteKey + AddKey batch), send + execution, from near-parameters 0.37.4
/// parameters.snap (protocol 86): action_receipt_creation 2 x 0.1081 TGas, action_delete_key 2 x 0.0949,
/// action_add_function_call_key 2 x 0.1022 + its bytes (DEVICE_METHODS and the receiver, ~250 B at 47.7 Mgas at most:
/// ~0.012), and the data receipt its result sends to `on_keys_replaced` (data_receipt_creation_base 2 x 0.0365, an
/// empty result): 0.70 TGas, budgeted 1.
const GAS_REPLACE_RECEIPT: u64 = TGAS;

/// `on_keys_replaced`'s static gas for `keys` keys, and `on_keys_switched`'s own budget for `keys` keys: sized by
/// the call's keys, so a small switch attaches no 32-key budget.
const fn keys_cb_gas(keys: u64) -> u64 {
    cb_gas(BURN_KEY_CB + BURN_SWITCH_PER_KEY * keys + CB_MARGIN)
}

/// `on_keys_switched`'s static gas for a switch of `adds` + `removes` keys, at the worst path (every add listed, so
/// failed and replaced; only an add can be): its own budget, then one GAS_REPLACE_RECEIPT per add (each replace its
/// own receipt), the `on_keys_replaced` function-call action that joins them (GAS_PER_ACTION) and its budget.
const fn keys_switched_gas(adds: u64, removes: u64) -> u64 {
    keys_cb_gas(adds + removes)
        + if adds > 0 { GAS_REPLACE_RECEIPT * adds + GAS_PER_ACTION * TGAS + keys_cb_gas(adds) } else { 0 }
}

/// v1.7 (WP6s): whether joined result `i` of a switch's callback landed (a key op returns no value).
pub(crate) fn landed(i: usize) -> bool {
    !matches!(env::promise_result_checked(i as u64, 0), Err(PromiseError::Failed))
}

/// v1.4.1: `device_key_added{public_key, replaced, ok}`.
fn key_event(pk_json: &str, replaced: bool, ok: bool) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"device_key_added\",\"data\":{{\"public_key\":{pk_json},\"replaced\":{replaced},\"ok\":{ok}}}}}"
    ));
}

/// v1.6: `device_key_removed{public_key, ok}` (ok: false = the key did not exist).
pub(crate) fn key_removed_event(public_key: &PublicKey, ok: bool) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"device_key_removed\",\"data\":{{\"public_key\":{},\"ok\":{ok}}}}}",
        jstr(&String::from(public_key))
    ));
}

/// The configured verifier (default intents.near; v1.6.1: the effective config's, same value).
pub(crate) fn verifier() -> AccountId {
    intents::effective_oneclick().intents
}

fn remove_dest(dest_id: u32, by: &str) {
    let mut d = intents::dests();
    let n = d.list.len();
    d.list.retain(|(i, _)| *i != dest_id);
    if d.list.len() == n {
        fail("E_NO_DEST");
    }
    intents::save_dests(&d);
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"withdraw_destination_removed\",\"data\":{{\"dest_id\":{dest_id},\"by\":\"{by}\"}}}}"
    ));
}

// v1.3.2 / v1.7 (C70-52) owner withdrawals
/// Compiled ceiling on distinct tokens in one `withdraw_all` call: proved in `tests/v170_withdraw_all.rs`
/// under 128 joined views (N4), 100 logs & 16,384 B receipt log budget (N2), and 1,000 TGas tx cap.
pub const MAX_WITHDRAW_TOKENS_170: usize = 17;
const GAS_VIEW: u64 = 5;
pub(crate) const GAS_FT_STORAGE: u64 = 8;
pub(crate) const GAS_FT_SEND: u64 = 10;
/// v1.7 B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table: `on_withdraw_one` 10 -> 12 from 5.534 TGas at 2.0 MB.
const GAS_WITHDRAW_CB: u64 = 12;
const GAS_REPORT_CB: u64 = 25;
/// Phase 2 (`on_withdraw_all_balances`) budget = `BASE + k * PER_TOKEN` (fwd: 10+25=35 base, 18 per token).
const GAS_WITHDRAW_ALL_BASE: u64 = 56;
const GAS_WITHDRAW_ALL_PER_TOKEN: u64 = 23;
/// Entry gas floor (`GAS_VIEW + GAS_WITHDRAW_ALL_BASE + 9` own/fees) and per-token increment (`2 * GAS_VIEW + GAS_WITHDRAW_ALL_PER_TOKEN + 2`).
const GAS_WITHDRAW_ALL_ENTRY_BASE: u64 = 70;
const GAS_WITHDRAW_ALL_ENTRY_STEP: u64 = 35;

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocksView {
    pub wrap: Option<(String, U64)>,
    pub tokens: Vec<(AccountId, Option<(String, U64)>)>,
    pub in_flight: Option<U64>,
    pub route_live: bool,
    pub measure: bool,
    pub ceiling: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(crate = "near_sdk::serde")]
struct WithdrawAllArgs {
    to: AccountId,
    tokens: Vec<AccountId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keep: Option<U128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    probed: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(crate = "near_sdk::serde")]
struct WithdrawReportArgs {
    to: AccountId,
    items: Vec<(AccountId, U128)>,
    /// v1.4.8 (UNR-A-03): native NEAR kept back for the skipped items' deposits, so the owner
    /// can call again for them without a top-up (absent in pre-v1.4.8 in-flight callbacks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keep: Option<U128>,
    /// v1.7 (C70-52 WD2): `wa:<prefix>` lock holder acquired in phase 2 and released in report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    holder: Option<String>,
}

/// Worst-case storage stake temporarily held by one `wa:` / `close:` lock record while phase 2
/// transfers are in flight (`2` prefix + token + `4` + `19` holder + `8` u64 + `40` trie overhead,
/// rounded up to `80 + token.len()` bytes) so `keep` leaves enough liquid for a retry to lock and send.
const LOCK_RECORD_OVERHEAD_BYTES: u128 = 80;

pub(crate) fn lock_keep(q: &str) -> u128 {
    LOCK_RECORD_OVERHEAD_BYTES
        .saturating_add(q.len() as u128)
        .saturating_mul(env::storage_byte_cost().as_yoctonear())
}

/// Locks `q` under `holder` for dispatch and deducts `cost` plus the lock's storage stake from
/// `budget`. If storage stake leaves less than `cost`, unlocks `q` and returns `false` so the
/// caller skips cleanly (`low_native`) without tripping `LackBalanceForState` (WD2).
pub(crate) fn lock_and_spend(q: &str, holder: &str, cost: u128, budget: &mut u128) -> bool {
    if *budget < cost {
        return false;
    }
    let liq0 = liquid_balance();
    chain::lock(q, holder);
    let stake = liq0.saturating_sub(liquid_balance());
    let total = cost.saturating_add(stake);
    if *budget < total {
        chain::unlock(q, holder);
        return false;
    }
    *budget -= total;
    true
}

/// Shared per-item FT mover for `on_withdraw_all_balances` and C70-50 (`close_account`):
/// skips if locked (`locked`) or if native `budget` cannot cover `cost` + lock storage (`low_native`),
/// otherwise acquires `holder` lock and schedules `ft_to`.
pub(crate) fn withdraw_ft_item(
    token: &AccountId,
    amount: u128,
    to: &AccountId,
    register: bool,
    holder: &str,
    budget: &mut u128,
    keep: &mut u128,
) -> Option<near_sdk::PromiseIndex> {
    let cost = if register { MAX_STORAGE_DEPOSIT + 1 } else { 1 };
    if let Some((_, until)) = chain::lock_of(token.as_str()) {
        withdraw_skipped_until(token.as_str(), amount, to, "locked", until);
        *keep = keep.saturating_add(cost).saturating_add(lock_keep(token.as_str()));
        return None;
    }
    if !lock_and_spend(token.as_str(), holder, cost, budget) {
        withdraw_skipped(token.as_str(), amount, to, cost);
        *keep = keep.saturating_add(cost).saturating_add(lock_keep(token.as_str()));
        return None;
    }
    Some(ft_to(token, amount, to, register))
}

/// `ft_transfer(to, amount)` on `token`, optionally after `storage_deposit(to,
/// registration_only)` (chained with .then so the transfer runs even if the token has no
/// storage_deposit). Returns the index of the transfer promise.
fn ft_to(token: &AccountId, amount: u128, to: &AccountId, register: bool) -> near_sdk::PromiseIndex {
    let transfer_args = format!("{{\"receiver_id\":\"{to}\",\"amount\":\"{amount}\"}}");
    if register {
        let reg = env::promise_create(
            token.clone(),
            "storage_deposit",
            format!("{{\"account_id\":\"{to}\",\"registration_only\":true}}").as_bytes(),
            NearToken::from_yoctonear(MAX_STORAGE_DEPOSIT),
            Gas::from_tgas(GAS_FT_STORAGE),
        );
        env::promise_then(
            reg,
            token.clone(),
            "ft_transfer",
            transfer_args.as_bytes(),
            NearToken::from_yoctonear(1),
            Gas::from_tgas(GAS_FT_SEND),
        )
    } else {
        env::promise_create(
            token.clone(),
            "ft_transfer",
            transfer_args.as_bytes(),
            NearToken::from_yoctonear(1),
            Gas::from_tgas(GAS_FT_SEND),
        )
    }
}

/// v1.4.8 (UNR-A-05): a Plach asset id naming this account (`nep141:<self>`), refused like
/// `token == self` in StorageDeposit / FtTransferCall / DexWithdraw (INV-16).
fn names_self(asset_id: &str, me: &AccountId) -> bool {
    asset_id.strip_prefix("nep141:") == Some(me.as_str())
}

/// v1.4.8 (UNR-A-03): an owner_withdraw_all item not sent because the native liquid balance
/// can't pay its deposit (`needed_yocto`: 1 yocto, or + MAX_STORAGE_DEPOSIT to register `to`).
/// Reported as `owner_withdraw{ok: false}` plus this event; top up NEAR and call again.
fn withdraw_skipped(token: &str, amount: u128, to: &AccountId, needed: u128) {
    withdraw_event(token, amount, to, false);
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_skipped\",\"data\":{{\"token\":\"{token}\",\"amount\":\"{amount}\",\"to\":\"{to}\",\"reason\":\"low_native\",\"needed_yocto\":\"{needed}\"}}}}"
    ));
}

fn withdraw_skipped_until(token: &str, amount: u128, to: &AccountId, reason: &str, until: u64) {
    withdraw_event(token, amount, to, false);
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw_skipped\",\"data\":{{\"token\":\"{token}\",\"amount\":\"{amount}\",\"to\":\"{to}\",\"reason\":\"{reason}\",\"until\":\"{until}\"}}}}"
    ));
}

fn withdraw_event(token: &str, amount: u128, to: &AccountId, ok: bool) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw\",\"data\":{{\"token\":\"{token}\",\"amount\":\"{amount}\",\"to\":\"{to}\",\"ok\":{ok}}}}}"
    ));
}

fn batch_for(
    batches: &mut Vec<(AccountId, near_sdk::PromiseIndex)>,
    rcv: AccountId,
) -> near_sdk::PromiseIndex {
    match batches.iter().find(|(a, _)| a == &rcv) {
        Some((_, i)) => *i,
        None => {
            let i = env::promise_batch_create(&rcv);
            batches.push((rcv, i));
            i
        }
    }
}

/// Balance not locked for storage staking (what can actually pay gas and deposits).
pub(crate) fn liquid_balance() -> u128 {
    let locked = (env::storage_usage() as u128).saturating_mul(env::storage_byte_cost().as_yoctonear());
    env::account_balance().as_yoctonear().saturating_sub(locked)
}

/// v1.7 (UNR-E-06): short-lived storage-stake hold for deferred `AddKey` / `SwitchKeys` /
/// `automation::rotate` receipts so same-block / same-batch calls cannot double-spend liquid NEAR
/// reserved for pending access-key storage.
pub const K_KEY_HOLD: &[u8] = b"kh";
const KEY_HOLD_TTL_BLOCKS: u64 = 20;

#[derive(near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Clone, Debug)]
#[borsh(crate = "near_sdk::borsh")]
struct KeyHold {
    tag: [u8; 8],
    until: u64,
    amount: u128,
}

pub(crate) fn key_hold_tag(prefix: &[u8], body: &[u8]) -> [u8; 8] {
    let mut buf = Vec::with_capacity(prefix.len() + body.len());
    buf.extend_from_slice(prefix);
    buf.extend_from_slice(body);
    let h = env::sha256_array(&buf);
    let mut out = [0u8; 8];
    out.copy_from_slice(&h[..8]);
    out
}

pub(crate) fn pending_key_hold() -> u128 {
    let Some(b) = env::storage_read(K_KEY_HOLD) else {
        return 0;
    };
    let Ok(list) = near_sdk::borsh::from_slice::<Vec<KeyHold>>(&b) else {
        return 0;
    };
    let now = env::block_height();
    list.into_iter().filter(|h| h.until > now).fold(0u128, |acc, h| acc.saturating_add(h.amount))
}

pub(crate) fn push_key_hold(tag: [u8; 8], amount: u128) {
    if amount == 0 {
        return;
    }
    let now = env::block_height();
    let mut list: Vec<KeyHold> = env::storage_read(K_KEY_HOLD)
        .and_then(|b| near_sdk::borsh::from_slice(&b).ok())
        .unwrap_or_default();
    list.retain(|h| h.until > now);
    list.push(KeyHold { tag, until: now.saturating_add(KEY_HOLD_TTL_BLOCKS), amount });
    env::storage_write(K_KEY_HOLD, &near_sdk::borsh::to_vec(&list).unwrap_or_else(|_| fail("E_STATE")));
}

pub(crate) fn release_key_hold(tag: [u8; 8]) {
    let now = env::block_height();
    let Some(b) = env::storage_read(K_KEY_HOLD) else {
        return;
    };
    let Ok(mut list) = near_sdk::borsh::from_slice::<Vec<KeyHold>>(&b) else {
        env::storage_remove(K_KEY_HOLD);
        return;
    };
    list.retain(|h| h.until > now);
    if let Some(pos) = list.iter().position(|h| h.tag == tag) {
        list.remove(pos);
    }
    if list.is_empty() {
        env::storage_remove(K_KEY_HOLD);
    } else {
        env::storage_write(K_KEY_HOLD, &near_sdk::borsh::to_vec(&list).unwrap_or_else(|_| fail("E_STATE")));
    }
}

/// v1.6.1: liquid NEAR less the route fees held in escrow (routing C.2.2) and pending key holds (UNR-E-06).
fn free_liquid() -> u128 {
    liquid_balance().saturating_sub(chain::escrow_total().saturating_add(pending_key_hold()))
}

impl TradingAccount {
    pub(crate) fn clear_for_close(&mut self) -> Vec<String> {
        let ids: Vec<String> = self.seen_orders.0.drain(..).map(|(id, _)| id).collect();
        self.day.spent_yocto = 0;
        ids
    }
}

/// JSON string literal (quoted + escaped). AccountIds and integers need no escaping.
pub(crate) fn jstr(v: &str) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| fail("E_JSON"))
}

// ---------------- v1.3 order storage (outside STATE) ----------------

/// v1.7 (plan §3.7, K2): order ids from here to `chain::CONT_BASE` (2^63) are reserved for a
/// future copy-trade role; 1.7.0 refuses them for every current role.
pub const COPY_ORDER_BASE: u64 = 1 << 62;

pub(crate) fn order_key(id: u64) -> [u8; 9] {
    let mut k = [0u8; 9];
    k[0] = b'o';
    k[1..].copy_from_slice(&id.to_le_bytes());
    k
}

pub(crate) fn u64_from(b: &[u8]) -> u64 {
    b.try_into().map(u64::from_le_bytes).unwrap_or_else(|_| fail("E_STATE"))
}

pub(crate) fn order_index() -> Vec<(u64, u64)> {
    env::storage_read(K_ORDER_INDEX)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or_default()
}

pub(crate) fn set_order_index(index: &Vec<(u64, u64)>) {
    if index.is_empty() {
        env::storage_remove(K_ORDER_INDEX);
    } else {
        env::storage_write(
            K_ORDER_INDEX,
            &near_sdk::borsh::to_vec(index).unwrap_or_else(|_| fail("E_STATE")),
        );
    }
}

pub(crate) fn load_order(id: u64) -> Option<Order> {
    env::storage_read(&order_key(id))
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
}

fn order_view(id: u64, check_route: bool) -> Option<OrderView> {
    load_order(id).map(|order| {
        let via = chain::load_via(id);
        let route = if via.is_some() || !check_route {
            None
        } else {
            chain::load_order_route(id).map(|ro| ro.to_view(&order.dexes))
        };
        OrderView {
            id: U64(id),
            order,
            via,
            route,
            rebased: chain::load_rebased(id),
            rate: chain::load_rate(id),
            revision: U64(fires::revision(id)),
            builder: builder::load_order(id),
        }
    })
}

/// The only writer of an order record: `op` lists the id exactly while the stored order is `pending`.
pub(crate) fn save_order(id: u64, o: &Order) {
    let existed = env::storage_write(
        &order_key(id),
        &near_sdk::borsh::to_vec(o).unwrap_or_else(|_| fail("E_STATE")),
    );
    if !o.pending && !existed {
        return;
    }
    let mut ids = pending_order_ids();
    match (ids.binary_search(&id), o.pending) {
        (Err(i), true) => ids.insert(i, id),
        (Ok(i), false) => {
            ids.remove(i);
        }
        _ => return,
    }
    set_pending_order_ids(&ids);
}

/// C70-29 (F2): `op`, the ids of the orders whose fire is in flight (stored `pending`), ascending. Kept by the
/// order store itself (`save_order`, `drop_orders`: nothing else writes or removes an order record), so
/// `upgrade::in_flight` reads it instead of loading every order (about 0.1 TGas an order, 100 TGas at 1,024).
/// `migrate` builds it on a hop from other code.
pub(crate) const K_ORDERS_PENDING: &[u8] = b"op";

pub(crate) fn pending_order_ids() -> Vec<u64> {
    env::storage_read(K_ORDERS_PENDING)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or_default()
}

fn set_pending_order_ids(ids: &Vec<u64>) {
    if ids.is_empty() {
        env::storage_remove(K_ORDERS_PENDING);
    } else {
        env::storage_write(
            K_ORDERS_PENDING,
            &near_sdk::borsh::to_vec(ids).unwrap_or_else(|_| fail("E_STATE")),
        );
    }
}

fn remove_order(id: u64) {
    remove_order_kind(id, true);
}

fn remove_order_kind(id: u64, chain_or_route: bool) {
    drop_orders(&[id], chain_or_route);
    let mut index = order_index();
    index.retain(|(i, _)| *i != id);
    set_order_index(&index);
}

/// Each order's records: the order, a Chain order's stored legs, and its stored max_out (INDEP-3).
/// v1.7 (WP3): its rebase (`rb`) and leg-2 rate (`rr`) too. C70-29: its `op` entry (one write for all).
pub(crate) fn drop_orders(ids: &[u64], chain_or_route: bool) {
    if ids.is_empty() {
        return;
    }
    for &id in ids {
        env::storage_remove(&order_key(id));
        venues::order_terms::remove(id);
        // v1.7 (WP1): its fire record (plan §5.7: removed with its order)
        fires::Rf::remove(id);
        // v1.7 (C70-28): its revision
        fires::remove_revision(id);
        // v1.7 (UNR-E-27): unconditionally remove `ov<id>` and `rb/rr<id>` (O(1) storage_remove) so
        // filled Chain orders and rebased plain orders with `rr` never leak storage.
        chain::remove_via(id);
        chain::drop_side(id);
    }
    if chain_or_route {
        chain::remove_order_routes(ids);
    }
    // v1.7 (C70-40): their builder records (one remove each)
    builder::remove_orders(ids);
    let mut pending = pending_order_ids();
    let n = pending.len();
    pending.retain(|p| !ids.contains(p));
    if pending.len() != n {
        set_pending_order_ids(&pending);
    }
}

/// v1.7 (WP3, A-04 / O-03): the next order id (the counter: ids are never reused) listed with
/// `expires_at_ns`, while fewer than `max` live orders are listed and the id is below the copy-trade
/// space; None otherwise (nothing written). A callback's: it prunes nothing.
pub(crate) fn new_order_slot(expires_at_ns: u64, max: u128) -> Option<u64> {
    let now = env::block_timestamp();
    let mut index = order_index();
    let live = index.iter().filter(|(_, e)| *e >= now).count();
    if u128::try_from(live).unwrap_or(u128::MAX) >= max {
        return None;
    }
    let id: u64 = env::storage_read(K_ORDER_NEXT).map_or(1, |b| u64_from(&b));
    if id >= COPY_ORDER_BASE {
        return None;
    }
    env::storage_write(K_ORDER_NEXT, &(id + 1).to_le_bytes());
    index.push((id, expires_at_ns));
    set_order_index(&index);
    Some(id)
}

/// v1.7 (WP5 5d, O-08 at the 256 ceiling; the contracts lane, 2026-10-05): the most expired orders
/// one placement removes (a cancel or a fire removes none). About 0.29 TGas each (sandbox: Chain
/// orders with max_out, 1,024 B triggers), so a placement stays near 14 TGas at any backlog
/// (client prepay 30). 1.6.0 removed every expired order (about 75 TGas at 256).
const PRUNE_CAP: usize = 32;

/// Removes at most `PRUNE_CAP` expired orders (expiry < now: an order fires up to its expiry) from
/// `index` and their records: the oldest expiry first, ties by order id, so the choice is
/// deterministic. Returns the live (unexpired) orders left; only they count against
/// `max_open_orders`. The caller writes the index back.
fn prune_expired(index: &mut Vec<(u64, u64)>, now: u64) -> usize {
    let mut expired: Vec<(u64, u64)> =
        index.iter().filter(|(_, e)| *e < now).map(|&(id, e)| (e, id)).collect();
    expired.sort_unstable();
    expired.truncate(PRUNE_CAP);
    drop_orders(&expired.iter().map(|&(_, id)| id).collect::<Vec<u64>>(), true);
    if let Some(&last) = expired.last() {
        index.retain(|&(id, e)| e >= now || (e, id) > last);
    }
    index.iter().filter(|(_, e)| *e >= now).count()
}

pub(crate) fn order_event(name: &str, id: u64) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{{\"order_id\":\"{id}\"}}}}"
    ));
}

/// Ops an automation-triggered order may contain besides its one swap.
fn check_order_op(o: &Order, op: &Op, wrap: &AccountId) -> Result<(), &'static str> {
    match op {
        Op::FtTransferCall { .. } | Op::PlachDepositNear { .. } => Ok(()),
        Op::ShardsBuy { .. } | Op::ShardsSell { .. } => Ok(()),
        // v1.6: checked against the order by check_order_swap in run (never a CurveClaim)
        Op::CurveBuy(_) | Op::CurveSell(_) => Ok(()),
        // v1.6: checked against the stored legs (check_chain_order); never an IntentsSwap
        Op::Chain(_) | Op::Route(_) => Ok(()),
        Op::StorageDeposit { .. } | Op::PlachRegisterAssets { .. } => Ok(()),
        Op::NearDeposit { amount } if &o.token_in == wrap && amount.0 <= o.amount_in.0 => Ok(()),
        _ => Err("E_ORDER_OPS"),
    }
}

/// The swap must be exactly the order: same input token and amount, an order DEX, the order's
/// output token, and a parsed guaranteed output >= the order's min_out.
fn check_order_swap(
    o: &Order,
    dex: &AccountId,
    token_in: &AccountId,
    amount: u128,
    s: &Swap,
) -> Result<(), &'static str> {
    if token_in != &o.token_in
        || amount != o.amount_in.0
        || !o.dexes.contains(dex)
        || s.out != o.token_out.as_str()
    {
        return Err("E_ORDER_MISMATCH");
    }
    if s.min_out < o.min_out.0 {
        return Err("E_ORDER_MIN_OUT");
    }
    Ok(())
}

fn save_day_gas(start_ns: u64, total: u128) {
    let mut v = start_ns.to_le_bytes().to_vec();
    v.extend_from_slice(&total.to_le_bytes());
    env::storage_write(K_DAY_GAS, &v);
}

/// v1.7 (A-10): gives `x` back to the gas tally of the window starting at `start_ns`, if that is
/// still the stored window (a later day's tally is never touched).
pub(crate) fn release_day_gas(start_ns: u64, x: u128) {
    if let Some(b) = env::storage_read(K_DAY_GAS).filter(|b| b.len() == 24 && u64_from(&b[..8]) == start_ns) {
        let t = u128::from_le_bytes(b[8..].try_into().unwrap_or([0; 16]));
        save_day_gas(start_ns, t.saturating_sub(x));
    }
}

/// v1.2.1: gas tally of the window starting at `start_ns` (0 if the stored one is older).
/// v1.4.1: a still-live pre-v1.4.1 rolling-window record carries into the current UTC day.
fn day_gas(start_ns: u64) -> u128 {
    let now = env::block_timestamp();
    match env::storage_read(K_DAY_GAS) {
        Some(b)
            if b.len() == 24
                && (u64_from(&b[..8]) == start_ns
                    || (start_ns == utc_day_start(now) && legacy_live(u64_from(&b[..8]), now))) =>
        {
            u128::from_le_bytes(b[8..].try_into().unwrap_or([0; 16]))
        }
        _ => 0,
    }
}

// ---------------- v1.6: balances an owner withdraw never sends ----------------

/// Storage the signed path may still need after the account is emptied: the used-nonce store at
/// its cap (32 x 40 B) + the `ow` record with 4 auth keys + trie overhead. Kept liquid for an
/// owner with signatures on, so the next signed call never needs a top-up. v1.7 (WP4, A-14): with
/// the proven-key record `pa` at 4 keys too (4 + 4 x 65 B + its key and 40 B of overhead) the three
/// records take at most 1,947 B. v1.7 (C70-16, M5): `un` stays at 32 entries (a 33rd evicts), and
/// the nonce floor `uf` adds 2 + 8 + 40 = 50 B: the four take at most 1,997 B (`un` 2 + 4 + 32 x 40
/// + 40 = 1,326; `ow` 2 + 273 + 40 = 315; `pa` 2 + 264 + 40 = 306; `uf` 50).
///
/// Stage B: `qp` adds 43 B (2 + 1 + 40), giving 1,997 + 43 = 2,040 B <= 2,048 B.
pub const SIGNED_STATE_BYTES: u128 = 2_048;

/// Pure read of platform-paid storage freed by Phase 4 (`K_PC` removed or stage-2 paging started)
/// while factory repayment (`K_PX`) is still owed or in flight (`UNR-E-02`).
fn platform_close_hold() -> u128 {
    if close::factory_in_flight() {
        return u128::MAX;
    }
    if env::storage_has_key(platform::records::K_PC) && !close::platform_clearing_started() {
        return 0;
    }
    let Some(raw) = env::storage_read(platform::records::K_PX) else {
        return 0;
    };
    let Ok(px) = near_sdk::borsh::from_slice::<platform::records::Px>(&raw) else {
        return 0;
    };
    let byte_cost = env::storage_byte_cost().as_yoctonear();
    let px_bytes = (platform::records::K_PX.len() + raw.len() + 40) as u128;
    let px_cost = px_bytes.saturating_mul(byte_cost);
    px.platform_paid
        .saturating_sub(px_cost)
        .saturating_add(u128::from(px.sync_paid_bytes).saturating_mul(byte_cost))
}

impl TradingAccount {
    /// Liquid NEAR an owner withdraw leaves in place: escrowed route fees (routing C.2.2),
    /// with owner signatures on the signed-path state reserve, pending key-install storage holds
    /// (`UNR-E-06`), and platform-paid storage freed before factory close repayment (`UNR-E-02`).
    /// Pure (INDEP-1): every door that reads it sweeps expired routes (`expire_routes`) BEFORE
    /// reading `liquid_balance()`, so the paid escrow is neither held nor counted as liquid.
    pub(crate) fn owner_hold(&self) -> u128 {
        let signed = if owner::owner_auth(&self.owner).signed_enabled {
            SIGNED_STATE_BYTES.saturating_mul(env::storage_byte_cost().as_yoctonear())
        } else {
            0
        };
        chain::escrow_total()
            .saturating_add(signed)
            .saturating_add(pending_key_hold())
            .saturating_add(platform_close_hold())
    }

    pub(crate) fn withdraw_hold(&self) -> u128 {
        self.owner_hold().saturating_add(if chain::in_flight_count() > 0 || chain::escrow_total() > 0 {
            RESERVE
        } else {
            0
        })
    }

    /// v1.6: a refunded IntentsSwap returns its counted spend to the daily window it was charged
    /// in: the escrowed fee, and the input pro rata to what came back (`returned`, capped).
    /// Funding failed (nothing left the account): the input came back through `finish_settle`,
    /// so only the escrowed fee's spend is released here.
    pub(crate) fn release_route_fee(&mut self, rid: &str) {
        let k = [K_ROUTE_SPEND, rid.as_bytes()].concat();
        if let Some((day_start, _, fee)) =
            env::storage_read(&k).and_then(|b| near_sdk::borsh::from_slice::<(u64, u128, u128)>(&b).ok())
        {
            env::storage_remove(&k);
            if self.day.start_ns == day_start {
                self.day.spent_yocto = self.day.spent_yocto.saturating_sub(fee);
            }
        }
    }

    pub(crate) fn release_route_spend(&mut self, rid: &str, returned: u128) {
        let k = [K_ROUTE_SPEND, rid.as_bytes()].concat();
        let Some((day_start, amount, fee)) =
            env::storage_read(&k).and_then(|b| near_sdk::borsh::from_slice::<(u64, u128, u128)>(&b).ok())
        else {
            return;
        };
        env::storage_remove(&k);
        // V16-07: input AND escrowed fee pro rata to what came back (the rest was traded and paid)
        let back = mul_div(amount.saturating_add(fee), returned.min(amount), amount.max(1));
        if self.day.start_ns == day_start {
            self.day.spent_yocto = self.day.spent_yocto.saturating_sub(back);
        }
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"route_spend_released\",\"data\":{{\"id\":{},\"amount\":\"{back}\"}}}}",
            jstr(rid)
        ));
    }
}

/// `rs` + route id: (day start, counted input, escrowed fee) of an IntentsSwap.
pub(crate) const K_ROUTE_SPEND: &[u8] = b"rs";

fn save_route_spend(rid: &str, day_start: u64, amount: u128, fee: u128) {
    let k = [K_ROUTE_SPEND, rid.as_bytes()].concat();
    env::storage_write(
        &k,
        &near_sdk::borsh::to_vec(&(day_start, amount, fee)).unwrap_or_else(|_| fail("E_STATE")),
    );
}

/// The route's spend record once its delivery is proven (nothing to release).
pub(crate) fn drop_route_spend(rid: &str) {
    env::storage_remove(&[K_ROUTE_SPEND, rid.as_bytes()].concat());
}
