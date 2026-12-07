//! Factory (spec: docs/contract-spec.md v1). Creates one trading account per owner at
//! `<hex16(sha256(owner))>.<factory>` running the global contract by code hash.
//!
//! 1.3.0 (docs/owner-v16-spec.md §7): signed creation for key-derived owners
//! (`create_via_intents` + `on_auth` from the verifier, intents.near). The factory verifies the
//! owner's signed creation intent itself (owner-auth), records it, submits it to the verifier,
//! and creates the account in `on_auth` only against that record. Once `on_auth` holds the
//! user's NEAR it never panics: every failure refunds to the user's intents balance.
//! New state lives in raw keys only (`fv`, `fs`, `fp…`, `fo…`); the `Factory` borsh layout is
//! the 1.2.0 one, so an in-place redeploy needs no migration.
//!
//! 1.3.1 (WP7, docs/contracts/factory-lever.md): the factory's own upgrade lever, so its
//! full-access key can be deleted: the admin (the DAO) proposes a code hash, anyone stages the
//! bytes after the proposal and applies them after 3 × the code timelock (72 h on mainnet), and
//! the new code's `migrate_factory` completes the hand-over in the same batch. Nothing else
//! changes; new state is in the raw keys `fk` and `fq` only.
//!
//! 1.4.0 (WP8, plan §3.6; 1.3.1 was never deployed, so its lever ships here). The admin (the DAO
//! multisig) applies every change at its call: the 24 h code timelock and the 72 h lever wait are
//! gone (the coordinator, 2026-10-08, "industry standard"); every check on the code itself stays
//! (the staged bytes' sha256, the accepted `from` list, the migrate guard, the apply gas floor,
//! the restrict-only doors). New: the platform config publisher and restrict channel
//! (`platform.rs`); `init` takes the config, the creator's `follow` and a gas key's `lanes`, with
//! its gas sized from the code kind, the allowlist and the automation install (X-03); the fixed
//! config allocation paid by the factory at `init` and through `allocate_config`;
//! `on_account_closed`; a lazy-aware `min_funding()`. New state is in raw keys only (`g…`); the
//! `Factory` borsh layout is 1.2.0's, so the in-place deploy over 1.3.0 needs no migration.
use near_sdk::json_types::{Base58CryptoHash, U128, U64};
use near_sdk::serde::{Deserialize, Serialize};
use near_sdk::store::LookupSet;
use near_sdk::{
    env, near, serde_json, AccountId, Allowance, Gas, GasWeight, NearToken, PanicOnDefault, Promise,
    PromiseError, PublicKey,
};
use owner_auth::{Home, MultiPayload, OwnerAuthInit, OwnerKind};

pub mod platform;

/// Must equal trading-account DEVICE_METHODS (v1.3 adds the order methods, v1.4 the intents ones).
pub const DEVICE_METHODS: &str = "execute,withdraw_to_owner,lower_caps,place_order,cancel_order,revoke_automation,withdraw_cross_chain,remove_withdraw_destination,withdraw_from_intents,execute_order";
pub const MIN_FUNDING: NearToken = NearToken::from_millinear(200);
pub const MAX_DEVICE_KEYS: usize = 4;
/// v1.2: the account's init temporarily deposits DCL's 0.5 NEAR registration minimum on each
/// DCL-kind DEX (0.4 returns in the same receipt, 0.1 stays locked and is reclaimable).
pub const DCL_REGISTRATION: NearToken = NearToken::from_millinear(500);
const MAX_FEE_BPS: u16 = 100;
// init also schedules wrap.storage_deposit (10 TGas, v1.1) + DCL registration (20 TGas per DCL dex, v1.2)
/// 1.4.0 (X-03): code that isn't platform-kind (1.6.0) keeps 1.3.0's 50 TGas for up to one DCL
/// entry, plus 20 TGas for each further one, plus 20 with an automation key (1.3.0: a fixed 50 /
/// 70, which two DCL entries outgrew).
const GAS_INIT_LEGACY_TGAS: u64 = 50;
const GAS_INIT_PER_DCL_TGAS: u64 = 20;
const GAS_INIT_AUTOMATION_TGAS: u64 = 20;
/// 1.4.0 (X-03, plan §5.12 "As built (WP10)" items 13-14): trading-account's `cb_gas` loading at
/// its size cap (`WASM_MAX_BYTES` 2,000,000 B), so a budget holds at any code size up to it.
pub const TA_LOAD_GAS: u64 = 35_445_963 + 1_089_295 * 2_000_000;
/// Platform-kind `init`'s own burn at the init read's ceiling, loading excluded (doc §A.2 a, CTO ruling 18 Nov
/// 09:28Z): `init` carries R, N_INIT and at most `platform::K_INIT` additive page, so its content, not only its bytes,
/// is bounded. Re-set by TA 1.7.0 WP5b W2 (docs/contracts/ta-170-wp5b-layout.md §4: init runs the page-load sync and
/// writes a row per overlay entry) by amendment A (a)'s formula, (measured worst at 2.0 MB - TA_LOAD_GAS) x 1.2 rounded
/// up to the next 5 TGas: sandbox row G4 (`g4_create_worst_init_read`, the create batch's receipt, loading included)
/// measured worst on the merged WP5b build (qc-wp5b-w23, W2c's frozen pages): the relayer page on the signed door with
/// the ceiling's keys, 72.132 TGas at 2.0 MB; 69.95 past TA_LOAD_GAS 2.1786; x 1.2 = 83.94, rounded up: 85 (75 before
/// WP5b; 90 on W2's 77.059, 95 on W2b's 77.226; CTO 24 Nov 20:27Z and 25 Nov 02:40Z: no constant stands where its
/// formula says otherwise, re-derived on every merged wasm; G4 asserts the equality). `init`'s budget is then
/// TA_LOAD_GAS + 85 + GAS_MARGIN = 89.18 TGas against 72.13 (G4 checks the need at 2.0 MB <= that budget / 1.2 = 74.32
/// on both doors). `auth_gas` passes its MIN_AUTH_GAS floor with or without an automation key (205.4 / 214.5 TGas), and
/// the signed door asks for the computed figure (`get_signed_config.min_auth_gas`).
/// Unburnt gas is refunded.
pub const BURN_INIT_PLATFORM: u64 = 85 * TGAS;
/// The registrations a non-lazy platform-kind `init` schedules: wNEAR `storage_deposit` (10 TGas),
/// then `on_init_registered` (trading-account `GAS_INIT_REG_CB` = cb_gas(5 TGas): BURN_INIT_REG_CB 3, TA 1.7.0
/// C70-42 B2's 2x rule). Platform-kind
/// code (trading-account 1.7.0+) registers nothing on DCL (DCL240-1: DCL 2.4.x has no
/// storage_withdraw, and swaps need no DCL storage).
const GAS_INIT_WRAP_REG: u64 = 10 * TGAS;
const GAS_INIT_REG_CB: u64 = TA_LOAD_GAS + 5 * TGAS;
/// The automation install: trading-account `GAS_AUTOMATION_CB` = cb_gas(11 TGas) (its AddKey
/// action costs are in the burn; C70-25 n2: its burn 5 TGas, was 3; TA 1.7.0 C70-42 B2's 2x rule: 9).
const GAS_INIT_AUTOMATION_CB: u64 = TA_LOAD_GAS + 11 * TGAS;
/// The margin on every fixed budget (trading-account `CB_MARGIN`).
const GAS_MARGIN: u64 = 2 * TGAS;
const TGAS: u64 = 1_000_000_000_000;
/// 1.4.0 (plan §3.3 WP8 rules, 5d2): the fixed config allocation (trading-account `px`, the fixed
/// slots of `pc` and the seq record: 2,054 B) plus `rl` at its role cap (8 secp256k1 keys, 620 B).
/// Config pages (docs/contracts/ta-170-config-pages.md §3.5 at 20 pages): `pc`'s fixed part grows by the
/// two `gen`s (8 B), the 20 pages' `read` seqs (160 B) and `relayer_was` at 255 key slots (+4 B): 2,506 + 172
/// (`tests_v140` builds it from the TA's own record sizes).
pub const ALLOCATION_BYTES: u128 = 2_678;
const _: () = assert!(ALLOCATION_BYTES == 2_506 + (platform::PC_FIXED_BYTES as u128 - 472));
/// 1.4.0: an allocation is paid only while the factory keeps at least this beyond its own storage
/// afterwards; below it the account is created without one (`allocation_deferred`; its
/// `request_allocation` gets it once the factory is funded). Signup never waits on it.
pub const ALLOCATION_FLOOR: NearToken = NearToken::from_near(1);
/// 1.4.0: `receive_allocation`'s gas (5d2 measured 7.90 TGas at the worst case; plan: >= 16, 30
/// recommended) and the callback's.
const GAS_RECEIVE_ALLOCATION: Gas = Gas::from_tgas(30);
const GAS_ON_ALLOCATED: Gas = Gas::from_tgas(5);
/// 1.4.0: a gas key's nonce lanes (trading-account `gas_key_nonces` ceiling).
pub const MAX_LANES: u32 = 16;
/// 1.4.0: the allocation record of an account (`ga` + account id): what the factory paid it.
const PREFIX_ALLOCATED: &[u8] = b"ga";
/// 1.4.0 (UNR-D-29): full 256-bit `sha256(owner)` recorded on `on_account_closed` (`fh` + account id)
/// so a different owner colliding on the 64-bit subaccount prefix cannot recreate a closed account.
const PREFIX_CLOSED_HASH: &[u8] = b"fh";
/// 1.4.0: the effective code's kind, bound to its hash (`gk`: borsh (hash, CodeKind)).
const KEY_CODE_KIND: &[u8] = b"gk";
/// 1.4.0: the native NEAR the factory holds for owed refunds (`go`: u128 LE, the sum of every `fo`
/// record's `near` written from 1.4.0 on), never spent on an allocation.
const KEY_OWED_NEAR: &[u8] = b"go";
/// 1.4.0: `on_auth`'s own burn (the signed message, the records, the config text and the batch's
/// action fees; its worst burn prints as `ON_AUTH burn V170` in tests/tests/v170_platform_create.rs
/// `terminal_signed_door_gas`) and its margin.
pub const GAS_ON_AUTH_OWN: u64 = 20 * TGAS;
/// 1.4.0: what `on_auth` keeps for building the batch after its gas check.
const GAS_CREATE_WORK: u64 = 10 * TGAS;
/// v1.4.7: trading-account MIN_AUTOMATION_ALLOWANCE (the account re-checks it in init).
const MIN_AUTOMATION_ALLOWANCE: u128 = 500_000_000_000_000_000_000_000;
/// v1.4.7: "no cap" (trading-account UNLIMITED); used when create_account gets no caps.
pub const UNLIMITED: u128 = u128::MAX;
const GAS_CALLBACK: Gas = Gas::from_tgas(10);

// ---- 1.3.0 signed creation (spec §7) ----
/// Default verifier (the NEAR Intents contract); `set_verifier` changes it (testnet).
pub const DEFAULT_VERIFIER: &str = "intents.near";
/// `create_via_intents` deposit (the relayer's): pays the pending record's storage, kept.
pub const PENDING_DEPOSIT: NearToken = NearToken::from_millinear(10);
/// The signed `auth_call.min_gas` must be at least this (init + callback + refund reserve).
pub const MIN_AUTH_GAS: Gas = Gas::from_tgas(200);
/// `on_auth` accepts a pending record until its deadline plus this: the auth call lands a few
/// blocks after intents checked the deadline.
pub const PENDING_GRACE_NS: u64 = 5 * 60 * 1_000_000_000;
const GAS_ON_INTENTS_EXECUTED: Gas = Gas::from_tgas(5);
const GAS_ON_CREATE_INTENTS: Gas = Gas::from_tgas(80);
const GAS_WRAP_DEPOSIT: Gas = Gas::from_tgas(5);
const GAS_REFUND_TRANSFER: Gas = Gas::from_tgas(60);
const GAS_ON_REFUND: Gas = Gas::from_tgas(5);
/// What a refund to intents costs (wrap batch + callback); `on_auth` keeps it back.
pub const GAS_REFUND: Gas = Gas::from_tgas(70);
const KEY_VERIFIER: &[u8] = b"fv";
const KEY_SIGNED_CODE: &[u8] = b"fs";
const PREFIX_PENDING: &[u8] = b"fp";
const PREFIX_OWED: &[u8] = b"fo";
// ---- 1.3.0 admin levers (docs/audit/v160-future-proofing.md F-06, F-17, F-20) ----
/// Allowlist size bound for `set_dex_allowlist` (the 1.6 mainnet list has 24 entries).
pub const MAX_DEXES: usize = 32;
const KEY_PENDING_CODE: &[u8] = b"fc";
/// 1.3.x's code timelock (`ft`): no longer read (1.4.0: nothing waits); kept in the bootstrap
/// guard's list of 1.3.0 keys.
const KEY_CODE_TIMELOCK: &[u8] = b"ft";
const KEY_PENDING_ADMIN: &[u8] = b"fa";
/// Set once the one-time 1.2.0 → 1.3.0 bootstrap ran (or by a 1.3.0 `new`): `migrate` refuses.
const KEY_BOOTSTRAPPED: &[u8] = b"fb";
// ---- 1.3.0 review-2 fixes (docs/audit/v160-internal-review-2.md R2-07, R2-08, R2-13) ----
/// A proposed allowlist / fee config (same timelock as the code).
const KEY_PENDING_DEXES: &[u8] = b"fl";
const KEY_PENDING_FEE: &[u8] = b"fg";
/// The code hash `revoke_signed_code` pulled: no creation on it until another proposal is effective.
const KEY_REVOKED_CODE: &[u8] = b"fr";
/// Creation pause (`pause_creation`): borsh `Option<u64>` = the timelocked resume eta.
const KEY_PAUSED: &[u8] = b"fz";
/// F4 (external audit): a proposed verifier (`set_verifier`), same timelock as the code.
const KEY_PENDING_VERIFIER: &[u8] = b"fx";
/// 1.3.1 (WP7): the proposed next factory code (`propose_factory_code`).
const KEY_LEVER_PENDING: &[u8] = b"fk";
/// 1.3.1 (WP7): the staged bytes of that code (`stage_factory_code`).
const KEY_LEVER_CODE: &[u8] = b"fq";
/// 1.3.1: this code's version (Cargo's; a `lever-test` build differs so the sandbox can hop).
pub const FACTORY_VERSION: &str =
    if cfg!(feature = "lever-test") { "1.4.0-lever-test" } else { env!("CARGO_PKG_VERSION") };
/// 1.3.1: the versions whose `apply_factory_code` may hand over to THIS code. Each later
/// version lists its own (plan §3.6: one migration entry point per version). 1.4.0: 1.3.1 was
/// never deployed (mainnet runs 1.3.0, which has no lever: 1.4.0 goes in place with the
/// full-access key), so the only hand-over is from 1.4.0 itself (a no-op hop, or its lever-test
/// build).
pub const MIGRATE_FROM: &[&str] = &["1.4.0"];
/// 1.3.1: `apply_factory_code` needs this much prepaid gas (the deploy of ~0.35 MB plus
/// `migrate_factory`; measured in contracts/tests/tests/factory_lever.rs).
pub const MIN_APPLY_GAS: Gas = Gas::from_tgas(200);
/// 1.3.1: the static gas of `migrate_factory` in the batch (plus all leftover by weight).
const GAS_MIGRATE_FACTORY: Gas = Gas::from_tgas(20);
/// At most this many `RheaDcl` entries: every new account's `init` sends DCL_REGISTRATION to
/// each (R2-07 cap: init deposits ≤ 1 N; the other kinds get no deposit at init).
pub const MAX_DCL_ENTRIES: usize = 2;

/// Same JSON shape as trading-account's Caps / Dex (passed through to `init`).
#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct Caps {
    pub max_trade_yocto: U128,
    pub daily_cap_yocto: U128,
}

/// v1.4.7: an automation key (24/7 orders) the account installs in `init`. Same JSON shape as
/// trading-account's AutomationInit.
#[near(serializers = [json])]
#[derive(Clone)]
pub struct AutomationInit {
    pub public_key: PublicKey,
    pub allowance: U128,
    /// 1.1.1 (account v1.4.8): None = no weekly relayer limit (the default); Some = opt-in
    pub weekly_yocto: Option<U128>,
    /// 1.4.0 (WP10 A1, platform-kind code only): install a NEP-611 gas key with this many nonce
    /// lanes (1..=16); it carries no allowance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lanes: Option<u32>,
}

/// 1.4.0: what the accounts a code hash creates do at `init` (set with the hash).
#[near(serializers = [borsh, json])]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct CodeKind {
    /// The code reads the platform config (trading-account 1.7.0+): `init` takes `{platform,
    /// follow}` and the factory-paid allocation, and `lanes`.
    pub platform: bool,
    /// The code registers nothing at `init` (AC-01): `min_funding()` has no DCL part and `init`
    /// gets no registration gas.
    pub lazy: bool,
}

/// 1.4.0: the platform part of `init` (platform-kind code only): the init read (the text of a
/// `get_platform_pages` value: the restrictions, the 8 narrowing pages and at most `platform::K_INIT` published
/// additive page, `platform::init_read`), and what the factory attached for the fixed allocation and the
/// carried pages' items (0 = deferred).
#[near(serializers = [json])]
pub struct PlatformInit {
    pub config: String,
    pub paid: U128,
}

#[near(serializers = [borsh, json])]
#[derive(Clone, PartialEq, Debug)]
pub enum DexKind {
    RheaClassic,
    RheaDcl,
    Plach,
    /// 1.2.0 (account v1.5.0): Shards tokens; `id` = the Shards factory (tokens `<label>.<id>`).
    ShardsToken,
    /// 1.3.0 (account v1.6.0, docs/venues-hooks.md): launchpad curve venues. Appended, so a
    /// stored 1.2.0 allowlist decodes unchanged; same JSON as the account's `DexKind`.
    AidolsCurve(AidolsPad),
    FactoryCurve(FactoryPad),
    /// `id` = the pad's token factory (tokens `<label>.<id>`), as ShardsToken.
    TokenCurve(TokenPad),
    Kelytra,
    /// Appended last (Borsh tag 8), matching `trading-account::msg::DexKind::Adapter`.
    Adapter,
}

impl DexKind {
    /// A variant with a pad (2 B of borsh).
    pub fn has_pad(&self) -> bool {
        matches!(self, DexKind::AidolsCurve(_) | DexKind::FactoryCurve(_) | DexKind::TokenCurve(_))
    }

    /// trading-account `dispatch::label_family`: its venues are every account one label under it.
    pub fn label_family(&self) -> bool {
        matches!(self, DexKind::ShardsToken | DexKind::TokenCurve(_))
    }
}

/// Same variants and JSON as trading-account `venues::AidolsPad`.
#[near(serializers = [borsh, json])]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AidolsPad {
    Near,
    Patata,
    /// gaypad.j1-racing.near (quote JAMBO)
    Jambo,
    /// v1/v2.whole-market.near (quote NEARDOG)
    Neardog,
}

/// Same variants and JSON as trading-account `venues::FactoryPad`.
#[near(serializers = [borsh, json])]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FactoryPad {
    VistaLaunch,
    VistaDex,
    Nearrr,
    Nira,
    MemeCooking,
    Dragonpad,
}

/// Same variants and JSON as trading-account `venues::TokenPad`.
#[near(serializers = [borsh, json])]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokenPad {
    NearFun,
    Umbra,
    RevShare,
    Nearmemefun,
    Token0,
    Chipfi,
    Npad,
}

#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct Dex {
    pub id: AccountId,
    pub kind: DexKind,
}

#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct FeeConfig {
    pub fee_bps: u16,
    pub fee_recipient: AccountId,
}

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct Factory {
    admin: AccountId,
    code_hash: Base58CryptoHash,
    fee_config: FeeConfig,
    dex_allowlist: Vec<Dex>,
    wrap: AccountId,
    /// Accounts created or being created (sync E_EXISTS; removed again on failure).
    created: LookupSet<AccountId>,
}

#[derive(Serialize)]
#[serde(crate = "near_sdk::serde")]
struct InitArgs<'a> {
    owner: &'a AccountId,
    fee_config: &'a FeeConfig,
    caps: &'a Caps,
    dex_allowlist: &'a [Dex],
    wrap: &'a AccountId,
    #[serde(skip_serializing_if = "Option::is_none")]
    automation: Option<&'a AutomationInit>,
    /// 1.3.0: only on the signed path (absent on the NEAR-wallet door).
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_auth: Option<&'a OwnerAuthInit>,
    /// 1.3.0 (R2-11): the code hash this batch installs, so the account's auto-upgrade never
    /// schedules its own code again. Both doors; a ≤ 1.5 account ignores the field.
    code_hash: Base58CryptoHash,
    /// 1.4.0: platform-kind code only.
    #[serde(skip_serializing_if = "Option::is_none")]
    platform: Option<PlatformInit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    follow: Option<bool>,
    /// 1.4.0 (C70-40): the owner's one builder approval, platform-kind code only (TA 1.7.0 applies it in `init`
    /// as its `owner_approve_builder` does).
    #[serde(skip_serializing_if = "Option::is_none")]
    approve_builder: Option<&'a BuilderApproval>,
}

/// 1.4.0 (C70-40): a builder approval at creation (TA 1.7.0's `owner_approve_builder{builder, max_fee}`): `builder`
/// may add up to `max_fee` tenths of a basis point (at most 1,000 = 1%, the TA's compiled ceiling) to this
/// account's trades.
#[near(serializers = [json])]
#[derive(Clone)]
#[serde(deny_unknown_fields)]
pub struct BuilderApproval {
    pub builder: AccountId,
    pub max_fee: u32,
}

/// TA 1.7.0's compiled ceiling of a builder fee (trading-account builder.rs MAX_BUILDER_FEE; the LIMITS row
/// `builder_max_fee` below carries the same ceiling).
pub const MAX_BUILDER_FEE: u32 = 1_000;
const _: () = assert!(platform::LIMITS[11].2 == MAX_BUILDER_FEE as u128);

#[near(serializers = [json])]
pub struct FactoryConfig {
    pub admin: AccountId,
    pub code_hash: Base58CryptoHash,
    pub fee_config: FeeConfig,
    pub dex_allowlist: Vec<Dex>,
    pub wrap: AccountId,
}

/// 1.3.0: the create message inside the signed `auth_call` (spec §7.2). 1.4.0: `v: 2` adds the
/// owner's `follow` choice and `automation.lanes` (inside the owner's signature, never a relayer
/// argument; U5); `v: 1` stays accepted (follow on).
#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct CreateMsg {
    pub v: u8,
    pub device_public_keys: Vec<PublicKey>,
    pub caps: Option<Caps>,
    pub automation: Option<AutomationInit>,
    #[serde(default)]
    pub follow: Option<bool>,
    /// 1.4.0 (C70-40): v2 only, inside the owner's signature (never a relayer argument).
    #[serde(default)]
    pub approve_builder: Option<BuilderApproval>,
}

/// The only intent a creation payload may hold (intents `AuthCall`, pinned fa44ede9).
#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", tag = "intent", rename_all = "snake_case", deny_unknown_fields)]
enum CreateIntent {
    AuthCall { contract_id: AccountId, msg: String, attached_deposit: U128, min_gas: U64 },
}

/// A verified creation waiting for `on_auth` (raw key `fp` ‖ sha256(owner ‖ 0 ‖ msg)).
#[near(serializers = [borsh])]
struct Pending {
    kind: OwnerKind,
    home: Home,
    /// the payload deadline
    expires_ns: u64,
    nonce: [u8; 32],
    deposit: u128,
}

/// A refund intents did not take (raw key `fo` ‖ owner): `near` still native, `wnear` already
/// wrapped in the factory's wNEAR balance. `retry_refund` resends both.
#[near(serializers = [borsh, json])]
#[derive(Default)]
pub struct Owed {
    pub near: U128,
    pub wnear: U128,
}

/// `check_create` result: what `create_via_intents` would create.
#[near(serializers = [json])]
pub struct CreateCheck {
    pub owner: AccountId,
    pub account: AccountId,
    pub kind: OwnerKind,
    pub home: Home,
    pub deposit: U128,
}

#[near(serializers = [json])]
pub struct AdminState {
    pub pending_code: Option<PendingCode>,
    pub code_timelock_ns: U64,
    pub pending_admin: Option<AccountId>,
    pub pending_dex_allowlist: Option<PendingDexes>,
    pub pending_fee_config: Option<PendingFee>,
    /// No creation on either door (`pause_creation`).
    pub creation_paused: bool,
    /// When a proposed resume takes effect (None: paused with no resume pending, or not paused).
    pub resume_eta_ns: Option<U64>,
    /// The revoked code hash while creation is blocked on it.
    pub revoked_code: Option<Base58CryptoHash>,
    /// F4: a proposed verifier not yet effective.
    pub pending_verifier: Option<PendingVerifier>,
}

/// A proposed verifier (`fx`): effective from `eta_ns`.
#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct PendingVerifier {
    pub verifier: AccountId,
    pub eta_ns: U64,
}

/// A proposed allowlist (`fl`): effective from `eta_ns`.
#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct PendingDexes {
    pub dex_allowlist: Vec<Dex>,
    pub eta_ns: U64,
}

/// A proposed fee config (`fg`): effective from `eta_ns`.
#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct PendingFee {
    pub fee_config: FeeConfig,
    pub eta_ns: U64,
}

#[near(serializers = [json])]
pub struct SignedConfig {
    pub verifier: AccountId,
    pub signed_code: bool,
    pub pending_deposit: U128,
    /// 1.4.0: the `auth_call.min_gas` a signed creation must carry for the effective code (with an
    /// automation key; at least MIN_AUTH_GAS).
    pub min_auth_gas: U64,
}

/// A proposed code hash (`fc`): effective from `eta_ns`.
#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct PendingCode {
    pub code_hash: Base58CryptoHash,
    pub signed_code: bool,
    pub eta_ns: U64,
}

/// 1.3.1 (WP7): a proposed next factory code (`fk`): appliable from `eta_ns`.
#[near(serializers = [borsh, json])]
#[derive(Clone)]
pub struct PendingFactoryCode {
    pub code_hash: Base58CryptoHash,
    pub eta_ns: U64,
}

/// 1.3.1 (WP7): `get_factory_code_state`.
#[near(serializers = [json])]
pub struct FactoryCodeState {
    pub version: String,
    pub pending: Option<PendingFactoryCode>,
    pub staged: bool,
    pub lever_timelock_ns: U64,
}

/// A verified creation: what the precommit stores and `check_create` reports.
struct Verified {
    owner: AccountId,
    account: AccountId,
    kind: OwnerKind,
    home: Home,
    deadline_ns: u64,
    nonce: [u8; 32],
    deposit: u128,
    msg: String,
}

/// The `create_account` key / automation checks (unchanged codes and order).
fn check_keys(keys: &[PublicKey], automation: Option<&AutomationInit>) -> Result<(), &'static str> {
    if keys.is_empty()
        || keys.len() > MAX_DEVICE_KEYS
        || keys.iter().any(|k| k.curve_type() == near_sdk::CurveType::MLDSA65)
        || (1..keys.len()).any(|i| keys[..i].contains(&keys[i]))
    {
        return Err("E_BAD_KEYS");
    }
    if let Some(a) = automation {
        if keys.contains(&a.public_key)
            || a.public_key.curve_type() == near_sdk::CurveType::MLDSA65
        {
            return Err("E_BAD_KEYS"); // a device key can't also be the relayer; ML-DSA-65 automation exceeds MIN_FUNDING/ALLOCATION_BYTES
        }
        // 1.4.0: a gas key (`lanes`) carries no allowance (trading-account `init`)
        match a.lanes {
            Some(n) if n == 0 || n > MAX_LANES => return Err("E_LANES"),
            Some(_) => {}
            None if a.allowance.0 < MIN_AUTOMATION_ALLOWANCE => return Err("E_ALLOWANCE"),
            None => {}
        }
    }
    Ok(())
}

/// `E_BAD_ALLOWLIST` unless: 1..=MAX_DEXES entries, unique ids, at most MAX_DCL_ENTRIES
/// `RheaDcl` (the only kind `init` sends a deposit to), and every id sane: not this factory or
/// an account under it (trading accounts), not `wrap`, not the verifier, not a key-derived
/// (implicit) id. Kinds are the `DexKind` variants (unknown kinds never parse).
fn check_allowlist(l: &[Dex], wrap: &AccountId, verifier: &AccountId) {
    let n = l.len();
    let me = env::current_account_id();
    let under_me = format!(".{me}");
    let dcl = l.iter().filter(|d| matches!(d.kind, DexKind::RheaDcl)).count();
    let bad_id = |id: &AccountId| {
        id == &me
            || id.as_str().ends_with(&under_me)
            || id == wrap
            || id == verifier
            || OwnerKind::from_id(id.as_str()) != OwnerKind::Named
    };
    // 1.4.0 (plan §3.3 5e n1): no two rows overlap (an exact row one label under a label row: an
    // account's dispatch would resolve a venue to both)
    fn fam(d: &Dex) -> (&str, Option<&DexKind>) {
        (d.id.as_str(), Some(&d.kind))
    }
    if n == 0
        || n > MAX_DEXES
        || dcl > MAX_DCL_ENTRIES
        || l.iter().any(|d| bad_id(&d.id))
        || (1..n).any(|i| l[..i].iter().any(|d| platform::overlap(fam(d), fam(&l[i]))))
    {
        env::panic_str("E_BAD_ALLOWLIST");
    }
}

fn parse_create_msg(msg: &str) -> Result<CreateMsg, &'static str> {
    let m: CreateMsg = serde_json::from_slice(msg.as_bytes()).map_err(|_| "E_MSG")?;
    // v1: 1.3.0's fields only; v2 (1.4.0): `follow` and `automation.lanes`
    let v2_fields = m.follow.is_some()
        || m.automation.as_ref().is_some_and(|a| a.lanes.is_some())
        || m.approve_builder.is_some();
    if !(m.v == 2 || (m.v == 1 && !v2_fields)) {
        return Err("E_MSG");
    }
    check_keys(&m.device_public_keys, m.automation.as_ref())?;
    Ok(m)
}

fn pending_key(owner: &str, msg: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(owner.len() + 1 + msg.len());
    m.extend_from_slice(owner.as_bytes());
    m.push(0);
    m.extend_from_slice(msg.as_bytes());
    [PREFIX_PENDING, &env::sha256_array(&m)].concat()
}

fn owed_key(owner: &AccountId) -> Vec<u8> {
    [PREFIX_OWED, owner.as_bytes()].concat()
}

fn read<T: near_sdk::borsh::BorshDeserialize>(key: &[u8]) -> Option<T> {
    env::storage_read(key).and_then(|b| near_sdk::borsh::from_slice(&b).ok())
}

fn write<T: near_sdk::borsh::BorshSerialize>(key: &[u8], v: &T) {
    env::storage_write(key, &near_sdk::borsh::to_vec(v).unwrap_or_else(|_| env::panic_str("E_BORSH")));
}

fn event(name: &str, data: serde_json::Value) {
    env::log_str(&format!(
        "EVENT_JSON:{}",
        serde_json::json!({"standard": "nttrade", "version": "1", "event": name, "data": data})
    ));
}

/// 1.4.0 (X-03): `init`'s gas for the code kind, the allowlist and the automation install. Code that
/// isn't platform-kind (1.6.0): 50 TGas with up to one DCL entry, 20 more per further entry, 20 more
/// with an automation key. Platform-kind code: its own burn at the published config's ceiling,
/// loading at the TA's size cap and a margin; the registrations unless it is lazy (wNEAR and its
/// callback; no DCL part, DCL240-1); the automation install's callback.
pub fn init_gas(kind: CodeKind, dexes: &[Dex], automation: bool) -> Gas {
    if !kind.platform {
        let dcl = dexes.iter().filter(|d| matches!(d.kind, DexKind::RheaDcl)).count() as u64;
        let auto = if automation { GAS_INIT_AUTOMATION_TGAS } else { 0 };
        return Gas::from_tgas(GAS_INIT_LEGACY_TGAS + GAS_INIT_PER_DCL_TGAS * dcl.saturating_sub(1) + auto);
    }
    let mut g = TA_LOAD_GAS + BURN_INIT_PLATFORM + GAS_MARGIN;
    if !kind.lazy {
        g += GAS_INIT_WRAP_REG + GAS_INIT_REG_CB;
    }
    if automation {
        g += GAS_INIT_AUTOMATION_CB;
    }
    Gas::from_gas(g)
}

/// 1.4.0: the gas a signed creation's `auth_call` must carry: `on_auth`'s own, `init`'s and
/// `on_create_intents`' (which keeps back a refund's).
pub fn auth_gas(kind: CodeKind, dexes: &[Dex], automation: bool) -> Gas {
    let need = GAS_ON_AUTH_OWN + init_gas(kind, dexes, automation).as_gas() + GAS_ON_CREATE_INTENTS.as_gas();
    Gas::from_gas(need.max(MIN_AUTH_GAS.as_gas()))
}

/// The arguments of one account creation (`create_account`, `on_auth`).
struct Create<'a> {
    owner: &'a AccountId,
    account: &'a AccountId,
    keys: Vec<PublicKey>,
    caps: Option<Caps>,
    automation: Option<&'a AutomationInit>,
    follow: Option<bool>,
    /// 1.4.0 (C70-40)
    approve_builder: Option<&'a BuilderApproval>,
    /// everything the creator attached
    deposit: NearToken,
    owner_auth: Option<&'a OwnerAuthInit>,
}

/// 1.4.0: what only platform-kind code honours: a gas key (`lanes`), `follow: false` and (C70-40) a
/// builder approval (`E_UNSUPPORTED` elsewhere, so code that ignores them never gets them silently).
fn check_kind(
    kind: CodeKind,
    automation: Option<&AutomationInit>,
    follow: Option<bool>,
    approve_builder: Option<&BuilderApproval>,
) -> Result<(), &'static str> {
    if !kind.platform
        && (automation.is_some_and(|a| a.lanes.is_some())
            || follow == Some(false)
            || approve_builder.is_some())
    {
        return Err("E_UNSUPPORTED");
    }
    Ok(())
}

/// 1.4.0 (C70-40): the approval's own bounds, checked before the batch as the account's `init` checks them: the
/// fee at most the compiled 1% (`E_BUILDER_FEE`), never the account itself (`E_BUILDER`). The account's live
/// `builder_max_fee` (a restriction may lower it) is the account's check; `init` refusing reverts the whole
/// batch, which refunds the creator as any failed creation.
fn check_builder(a: Option<&BuilderApproval>, account: &AccountId) -> Result<(), &'static str> {
    match a {
        Some(a) if a.max_fee > MAX_BUILDER_FEE => Err("E_BUILDER_FEE"),
        Some(a) if &a.builder == account => Err("E_BUILDER"),
        _ => Ok(()),
    }
}

/// `ga` ‖ account: what the factory paid an account for its config allocation (u128 LE).
fn alloc_key(account: &AccountId) -> Vec<u8> {
    [PREFIX_ALLOCATED, account.as_bytes()].concat()
}

/// `fh` ‖ account: full 256-bit `sha256(owner)` stored when an account closes.
fn closed_key(account: &AccountId) -> Vec<u8> {
    [PREFIX_CLOSED_HASH, account.as_bytes()].concat()
}

fn check_closed_owner(account: &AccountId, owner: &AccountId) -> Result<(), &'static str> {
    if let Some(stored) = env::storage_read(&closed_key(account)) {
        if stored.as_slice() != env::sha256_array(owner.as_bytes()) {
            return Err("E_CLOSED_HASH");
        }
    }
    Ok(())
}

/// 1.4.0: a creation's allocation record after its batch: kept (and logged) on success, cleared on
/// failure (the payment came back with the batch).
fn allocation_settled(account: &AccountId, ok: bool) {
    let key = alloc_key(account);
    let Some(amount) = read_u128(&key) else { return };
    if ok {
        event("allocation_paid", serde_json::json!({ "account": account, "amount": U128(amount) }));
    } else {
        env::storage_remove(&key);
    }
}

fn read_u128(key: &[u8]) -> Option<u128> {
    env::storage_read(key).and_then(|b| b.try_into().ok()).map(u128::from_le_bytes)
}

fn owed_near() -> u128 {
    read_u128(KEY_OWED_NEAR).unwrap_or(0)
}

fn set_owed_near(v: u128) {
    if v == 0 {
        env::storage_remove(KEY_OWED_NEAR);
    } else {
        env::storage_write(KEY_OWED_NEAR, &v.to_le_bytes());
    }
}

#[near]
impl Factory {
    #[init]
    pub fn new(
        admin: AccountId,
        code_hash: Base58CryptoHash,
        fee_config: FeeConfig,
        dex_allowlist: Vec<Dex>,
        wrap: AccountId,
        code_timelock_ns: Option<U64>,
    ) -> Self {
        if fee_config.fee_bps > MAX_FEE_BPS {
            env::panic_str("E_FEE");
        }
        // 1.4.0: nothing waits, so `code_timelock_ns` (1.3.0's choice for a fresh factory) is read
        // and ignored: a 1.3.x caller's arguments still parse
        let _ = code_timelock_ns;
        // a fresh 1.3.0 factory never had 1.2.0 state: no bootstrap
        env::storage_write(KEY_BOOTSTRAPPED, &[1]);
        let f = Self { admin, code_hash, fee_config, dex_allowlist, wrap, created: LookupSet::new(b"c") };
        f.remember_base(&f.dex_allowlist);
        f
    }

    /// Affects NEW accounts only; existing accounts change code only by their own upgrade.
    /// 1.3.0: `signed_code` flags the hash as a 1.6.0+ account code (owner signatures). Any hash
    /// set without `Some(true)` is unflagged, so an unflagged hash is never approved.
    /// 1.4.0: effective at once (the admin multisig's call; no timelock), for creation,
    /// `get_config` and `get_approved_code_hashes`. `code_kind` (absent = neither) binds what
    /// accounts on this hash do at `init` (`platform`: the config, `follow`, `lanes` and the
    /// factory-paid allocation; `lazy`: no registrations, so `min_funding()` has no DCL part). A
    /// 1.3.0 proposal still pending at the in-place deploy keeps its eta, and a call here replaces it.
    #[payable]
    pub fn set_code_hash(
        &mut self,
        code_hash: Base58CryptoHash,
        signed_code: Option<bool>,
        code_kind: Option<CodeKind>,
    ) {
        self.assert_admin();
        self.settle_code();
        let kind = code_kind.unwrap_or_default();
        let p = PendingCode { code_hash, signed_code: signed_code == Some(true), eta_ns: U64(self.eta()) };
        write(KEY_PENDING_CODE, &p);
        write(KEY_CODE_KIND, &(code_hash, kind));
        event(
            "code_hash_proposed",
            serde_json::json!({"code_hash": p.code_hash, "signed_code": p.signed_code, "eta_ns": p.eta_ns, "code_kind": kind}),
        );
    }

    /// 1.3.0: the ONE-TIME bootstrap of the in-place 1.2.0 → 1.3.0 redeploy, called by the
    /// factory account itself in the same tx as the code deploy (`#[private]`: only its
    /// full-access key can, and that key could redeploy any code anyway). Applies the account
    /// code hash + signed flag and the allowlist IMMEDIATELY (no timelock), drops any pending
    /// proposal, and can never run again (`E_BOOTSTRAPPED`, also on a factory made by 1.3.0
    /// `new`). Every later `set_code_hash` is timelocked.
    #[private]
    pub fn migrate(&mut self, code_hash: Base58CryptoHash, signed_code: bool, dex_allowlist: Vec<Dex>) {
        // R2-13: any 1.3.0 raw key means this is not the 1.2.0 state (e.g. a factory made by a
        // 1.3.0 `new` before `fb` existed)
        let v13 = [
            KEY_BOOTSTRAPPED,
            KEY_SIGNED_CODE,
            KEY_CODE_TIMELOCK,
            KEY_PENDING_CODE,
            KEY_VERIFIER,
            KEY_PENDING_ADMIN,
            KEY_PENDING_VERIFIER,
        ];
        if v13.iter().any(|k| env::storage_has_key(k)) {
            env::panic_str("E_BOOTSTRAPPED");
        }
        check_allowlist(&dex_allowlist, &self.wrap, &self.verifier());
        env::storage_write(KEY_BOOTSTRAPPED, &[1]);
        env::storage_remove(KEY_PENDING_CODE);
        self.code_hash = code_hash;
        env::storage_write(KEY_SIGNED_CODE, &[u8::from(signed_code)]);
        self.dex_allowlist = dex_allowlist;
        event(
            "factory_bootstrapped",
            serde_json::json!({ "code_hash": code_hash, "signed_code": signed_code, "dex_allowlist": self.dex_allowlist }),
        );
    }

    /// 1.3.0: drops the pending (not yet effective) code proposal.
    #[payable]
    pub fn cancel_code_hash(&mut self) {
        self.assert_admin();
        self.settle_code();
        let p: PendingCode = read(KEY_PENDING_CODE).unwrap_or_else(|| env::panic_str("E_NO_PENDING"));
        env::storage_remove(KEY_PENDING_CODE);
        event("code_hash_cancelled", serde_json::json!({ "code_hash": p.code_hash }));
    }

    /// 1.3.0: emergency, restrict-only, no delay: withdraws the signed approval of the
    /// effective code and drops any pending proposal. `get_approved_code_hashes` is empty, and
    /// NO account is created on that code by either door (R2-08: `E_CODE_REVOKED`) until a new
    /// proposal passes its timelock.
    #[payable]
    pub fn revoke_signed_code(&mut self) {
        self.assert_admin();
        self.settle_code();
        env::storage_write(KEY_SIGNED_CODE, &[0]);
        env::storage_remove(KEY_PENDING_CODE);
        // R2-08: no new account (either door) on the revoked code until another proposal is
        // effective
        write(KEY_REVOKED_CODE, &self.code_hash);
        event("signed_code_revoked", serde_json::json!({ "code_hash": self.code_hash }));
    }

    /// 1.3.0 (F-06): the venue allowlist NEW accounts get (`check_allowlist`). 1.4.0: effective at
    /// once (the admin multisig's call); it replaces a 1.3.0 proposal still pending.
    #[payable]
    pub fn set_dex_allowlist(&mut self, dex_allowlist: Vec<Dex>) {
        self.assert_admin();
        self.settle();
        self.remember_base(&self.dexes());
        check_allowlist(&dex_allowlist, &self.wrap, &self.verifier());
        // F4: nor the verifier proposed meanwhile
        if let Some(v) = read::<PendingVerifier>(KEY_PENDING_VERIFIER) {
            check_allowlist(&dex_allowlist, &self.wrap, &v.verifier);
        }
        // 1.4.0: a base row never overlaps an overlay venue the platform config ever listed
        // (accounts keep their base table; the older row would win there)
        platform::check_base_rows(&dex_allowlist);
        self.remember_base(&dex_allowlist);
        let p = PendingDexes { dex_allowlist, eta_ns: U64(self.eta()) };
        write(KEY_PENDING_DEXES, &p);
        event("dex_allowlist_proposed", serde_json::json!(p));
    }

    #[payable]
    pub fn cancel_dex_allowlist(&mut self) {
        self.assert_admin();
        self.settle();
        if !env::storage_remove(KEY_PENDING_DEXES) {
            env::panic_str("E_NO_PENDING");
        }
        event("dex_allowlist_cancelled", serde_json::json!({}));
    }

    /// 1.3.0 (F-17): the fee NEW accounts get (fee_bps ≤ 100, as in `new`). 1.4.0: effective at
    /// once (the admin multisig's call); it replaces a 1.3.0 proposal still pending.
    #[payable]
    pub fn set_fee_config(&mut self, fee_config: FeeConfig) {
        self.assert_admin();
        self.settle();
        if fee_config.fee_bps > MAX_FEE_BPS {
            env::panic_str("E_FEE");
        }
        let p = PendingFee { fee_config, eta_ns: U64(self.eta()) };
        write(KEY_PENDING_FEE, &p);
        event("fee_config_proposed", serde_json::json!(p));
    }

    #[payable]
    pub fn cancel_fee_config(&mut self) {
        self.assert_admin();
        self.settle();
        if !env::storage_remove(KEY_PENDING_FEE) {
            env::panic_str("E_NO_PENDING");
        }
        event("fee_config_cancelled", serde_json::json!({}));
    }

    /// 1.3.0 (R2-08): restrict-only, no delay: no account is created by either door
    /// (`E_PAUSED`; a signed creation already paid into `on_auth` is refunded). Also cancels a
    /// pending resume.
    #[payable]
    pub fn pause_creation(&mut self) {
        self.assert_admin();
        write(KEY_PAUSED, &None::<u64>);
        event("creation_paused", serde_json::json!({}));
    }

    /// 1.3.0 (R2-08): ends the pause; 1.4.0: at once (the admin multisig's call).
    #[payable]
    pub fn resume_creation(&mut self) {
        self.assert_admin();
        if !self.creation_paused() {
            env::panic_str("E_NOT_PAUSED");
        }
        let eta = self.eta();
        write(KEY_PAUSED, &Some(eta));
        event("creation_resume_proposed", serde_json::json!({ "eta_ns": U64(eta) }));
    }

    /// 1.3.0 (F-20): step 1 of an admin change; the new admin must `accept_admin`. A new
    /// proposal replaces the pending one.
    #[payable]
    pub fn propose_admin(&mut self, new_admin: AccountId) {
        self.assert_admin();
        env::storage_write(KEY_PENDING_ADMIN, new_admin.as_bytes());
        event("admin_proposed", serde_json::json!({ "admin": self.admin, "new_admin": new_admin }));
    }

    /// 1.3.0 (F-20): step 2, by the proposed admin (1 yocto).
    #[payable]
    pub fn accept_admin(&mut self) {
        near_sdk::assert_one_yocto();
        let pending = self.pending_admin().unwrap_or_else(|| env::panic_str("E_NO_PENDING"));
        if env::predecessor_account_id() != pending {
            env::panic_str("E_NOT_ADMIN");
        }
        env::storage_remove(KEY_PENDING_ADMIN);
        event("admin_accepted", serde_json::json!({ "old_admin": self.admin, "admin": pending }));
        self.admin = pending;
    }

    /// 1.3.0: the pending code proposal (None once effective or cancelled), the timelock and
    /// the pending admin. 1.4.0: the timelock is 0 (nothing waits); a pending entry can only be a
    /// 1.3.0 proposal that was pending at the in-place deploy.
    pub fn get_admin_state(&self) -> AdminState {
        AdminState {
            pending_code: read::<PendingCode>(KEY_PENDING_CODE)
                .filter(|p| p.eta_ns.0 > env::block_timestamp()),
            code_timelock_ns: U64(0),
            pending_admin: self.pending_admin(),
            pending_dex_allowlist: read::<PendingDexes>(KEY_PENDING_DEXES)
                .filter(|p| p.eta_ns.0 > env::block_timestamp()),
            pending_fee_config: read::<PendingFee>(KEY_PENDING_FEE)
                .filter(|p| p.eta_ns.0 > env::block_timestamp()),
            creation_paused: self.creation_paused(),
            resume_eta_ns: read::<Option<u64>>(KEY_PAUSED)
                .flatten()
                .filter(|e| *e > env::block_timestamp())
                .map(U64),
            revoked_code: self.revoked_code(),
            pending_verifier: read::<PendingVerifier>(KEY_PENDING_VERIFIER)
                .filter(|p| p.eta_ns.0 > env::block_timestamp()),
        }
    }

    /// 1.3.0: the verifier contract (NEAR Intents) that funds signed creations, calls `on_auth`
    /// and receives refunds. 1.4.0: effective at once (the admin multisig's call). F4 (external
    /// audit) had it timelocked, like
    /// the code, allowlist and fee (an instant switch let a compromised admin take every owed
    /// refund through the permissionless `retry_refund`). A new proposal replaces the pending one;
    /// `cancel_verifier` drops it. Event `verifier_proposed`; `verifier_set` when an admin call
    /// settles it (the effective value is read lazily, no poke needed).
    #[payable]
    pub fn set_verifier(&mut self, verifier: AccountId) {
        self.assert_admin();
        self.settle();
        // the effective and any pending allowlist must not list it (as `check_allowlist`)
        let listed = |l: &[Dex]| l.iter().any(|d| d.id == verifier);
        if listed(&self.dexes())
            || read::<PendingDexes>(KEY_PENDING_DEXES).is_some_and(|p| listed(&p.dex_allowlist))
            || platform::overlay_ever(verifier.as_str())
        {
            env::panic_str("E_BAD_ALLOWLIST");
        }
        let p = PendingVerifier { verifier, eta_ns: U64(self.eta()) };
        write(KEY_PENDING_VERIFIER, &p);
        event("verifier_proposed", serde_json::json!(p));
    }

    #[payable]
    pub fn cancel_verifier(&mut self) {
        self.assert_admin();
        self.settle();
        if !env::storage_remove(KEY_PENDING_VERIFIER) {
            env::panic_str("E_NO_PENDING");
        }
        event("verifier_cancelled", serde_json::json!({}));
    }

    /// `device_public_key` (single, v1 form) and/or `device_public_keys` (v1.3: 1-4 keys, so
    /// onboarding is one owner signature); all become FunctionCall keys to the account with
    /// DEVICE_METHODS. v1.2.1: the factory's own `created` entry storage is paid from the
    /// deposit (spam can't drain the factory); the rest goes to the account.
    #[payable]
    /// v1.4.7: `caps` optional (default: no cap, UNLIMITED); optional `automation` = the owner's
    /// automation key, installed by the account's `init` in the same batch (one signature).
    /// 1.1.1: `automation.weekly_yocto` optional, None = no weekly relayer limit (v1.4.8 code).
    /// 1.4.0: `follow` (absent = on) is the owner's choice for the platform config, and
    /// `automation.lanes` installs a gas key; both only on platform-kind code (`E_UNSUPPORTED`
    /// otherwise: code that can't honour them never gets them). The caller attaches `init`'s gas
    /// (`init_gas`) on top of this call's.
    pub fn create_account(
        &mut self,
        device_public_key: Option<PublicKey>,
        device_public_keys: Option<Vec<PublicKey>>,
        caps: Option<Caps>,
        automation: Option<AutomationInit>,
        follow: Option<bool>,
        approve_builder: Option<BuilderApproval>,
    ) -> Promise {
        let owner = env::predecessor_account_id();
        let account = self.account_for(owner.clone());
        let full_deposit = env::attached_deposit();
        if let Err(e) = self.check_open() {
            env::panic_str(e);
        }
        if full_deposit < self.min_funding() {
            env::panic_str("E_MIN_FUNDING");
        }
        let mut keys: Vec<PublicKey> = device_public_key.into_iter().collect();
        keys.extend(device_public_keys.unwrap_or_default());
        if let Err(e) = check_keys(&keys, automation.as_ref()) {
            env::panic_str(e);
        }
        if let Err(e) = check_kind(self.code_kind(), automation.as_ref(), follow, approve_builder.as_ref())
            .and_then(|()| check_builder(approve_builder.as_ref(), &account))
        {
            env::panic_str(e);
        }
        if let Err(e) = check_closed_owner(&account, &owner) {
            env::panic_str(e);
        }
        if !self.created.insert(account.clone()) {
            env::panic_str("E_EXISTS");
        }
        let c = Create {
            owner: &owner,
            account: &account,
            keys,
            caps,
            automation: automation.as_ref(),
            follow,
            approve_builder: approve_builder.as_ref(),
            deposit: full_deposit,
            owner_auth: None,
        };
        // on failure the entry is removed again (its storage freed), so the FULL deposit is refunded
        self.create_batch(c).then(
            Self::ext(env::current_account_id()).with_static_gas(GAS_CALLBACK).on_create(
                owner,
                account,
                U128(full_deposit.as_yoctonear()),
            ),
        )
    }

    #[private]
    pub fn on_create(&mut self, owner: AccountId, account: AccountId, deposit: U128) -> Option<AccountId> {
        let ok = near_sdk::is_promise_success();
        let ev = if ok { "account_created" } else { "create_failed" };
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{ev}\",\"data\":{{\"owner\":\"{owner}\",\"account\":\"{account}\"}}}}"
        ));
        if ok {
            env::storage_remove(&closed_key(&account));
            allocation_settled(&account, true);
            return Some(account);
        }
        allocation_settled(&account, false);
        self.created.remove(&account);
        Promise::new(owner).transfer(NearToken::from_yoctonear(deposit.0)).detach();
        None
    }

    // ------------------------------------------------------------ 1.3.0 signed creation

    /// Step 1 (relayer, spec §7.3): verifies the owner's signed creation intent, records it and
    /// submits it to the verifier. Nothing of the user's is held yet, so every check panics.
    #[payable]
    pub fn create_via_intents(&mut self, signed: MultiPayload) -> Promise {
        if env::attached_deposit() < PENDING_DEPOSIT {
            env::panic_str("E_PENDING_DEPOSIT");
        }
        let v = self.verify_create(&signed).unwrap_or_else(|e| env::panic_str(e));
        let key = pending_key(v.owner.as_str(), &v.msg);
        if read::<Pending>(&key).is_some_and(|p| env::block_timestamp() <= p.expires_ns) {
            env::panic_str("E_PENDING_EXISTS");
        }
        write(
            &key,
            &Pending {
                kind: v.kind,
                home: v.home,
                expires_ns: v.deadline_ns,
                nonce: v.nonce,
                deposit: v.deposit,
            },
        );
        let args = serde_json::to_vec(&serde_json::json!({ "signed": [signed] }))
            .unwrap_or_else(|_| env::panic_str("E_JSON"));
        Promise::new(self.verifier())
            .function_call_weight(
                "execute_intents",
                args,
                NearToken::from_yoctonear(0),
                Gas::from_gas(0),
                GasWeight(1),
            )
            .then(
                Self::ext(env::current_account_id())
                    .with_static_gas(GAS_ON_INTENTS_EXECUTED)
                    .with_unused_gas_weight(0)
                    .on_intents_executed(v.owner, v.msg, v.nonce.to_vec().into()),
            )
    }

    /// The checks of `create_via_intents` as a view (engine simulate step).
    pub fn check_create(&self, signed: MultiPayload) -> CreateCheck {
        let v = self.verify_create(&signed).unwrap_or_else(|e| env::panic_str(e));
        CreateCheck {
            owner: v.owner,
            account: v.account,
            kind: v.kind,
            home: v.home,
            deposit: U128(v.deposit),
        }
    }

    /// On failure (nonce used, low balance, paused) the record is dropped; on success nothing:
    /// `on_auth` may land before or after this.
    #[private]
    pub fn on_intents_executed(
        &mut self,
        owner: AccountId,
        msg: String,
        nonce: near_sdk::json_types::Base64VecU8,
    ) {
        if near_sdk::is_promise_success() {
            return;
        }
        let key = pending_key(owner.as_str(), &msg);
        if read::<Pending>(&key).is_some_and(|p| p.nonce[..] == nonce.0[..]) {
            env::storage_remove(&key);
        }
        event("create_intent_failed", serde_json::json!({ "owner": owner }));
    }

    /// Step 2 (the verifier's `auth_call`): `signer_id` signed `msg` and paid the attached
    /// deposit from its intents wNEAR. Only a wrong caller panics; past that, every failure
    /// refunds the deposit to the signer's intents balance.
    #[payable]
    pub fn on_auth(&mut self, signer_id: AccountId, msg: String) {
        if env::predecessor_account_id() != self.verifier() {
            env::panic_str("E_NOT_VERIFIER");
        }
        let d = env::attached_deposit();
        let key = pending_key(signer_id.as_str(), &msg);
        let pending = read::<Pending>(&key);
        let reason = match &pending {
            None => Some("no_precommit"),
            Some(p) if p.expires_ns.saturating_add(PENDING_GRACE_NS) < env::block_timestamp() => {
                Some("no_precommit")
            }
            Some(p) if p.deposit != d.as_yoctonear() => Some("mismatch"),
            Some(_) => None,
        };
        if pending.is_some() {
            env::storage_remove(&key); // single use, whatever happens next
        }
        let parsed = parse_create_msg(&msg);
        let reason = reason.or_else(|| parsed.as_ref().err().map(|_| "bad_msg"));
        let reason = reason.or((d < self.min_funding()).then_some("underfunded"));
        // V16-11: the code flag again (an admin code change between precommit and here must not
        // create a signer-kind account on code that ignores owner_auth)
        let reason = reason.or((!self.signed_code()).then_some("code_not_signed"));
        // R2-08: paused, or the code revoked, since the precommit
        let reason = reason.or(self.check_open().err().map(|_| "paused"));
        // 1.4.0: what the code can honour (a code change since the precommit), and the gas left
        // for `init` and its callback (the refund below needs only GAS_REFUND, which
        // MIN_AUTH_GAS keeps)
        let kind = self.code_kind();
        let reason = reason.or_else(|| {
            let m = parsed.as_ref().ok()?;
            if check_kind(kind, m.automation.as_ref(), m.follow, m.approve_builder.as_ref()).is_err() {
                return Some("unsupported");
            }
            // C70-40: verify_create checked it at precommit; the account id is the signer's, unchanged
            if check_builder(m.approve_builder.as_ref(), &self.account_for(signer_id.clone())).is_err() {
                return Some("bad_msg");
            }
            let need = init_gas(kind, &self.dexes(), m.automation.is_some())
                .as_gas()
                .saturating_add(GAS_ON_CREATE_INTENTS.as_gas())
                .saturating_add(GAS_CREATE_WORK);
            let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
            (left < need).then_some("gas")
        });
        let (Some(p), Ok(m), None) = (pending, parsed, reason) else {
            return self.refund_to_intents(signer_id, d.as_yoctonear(), 0, reason.unwrap_or("bad_msg"));
        };
        let account = self.account_for(signer_id.clone());
        if check_closed_owner(&account, &signer_id).is_err() {
            return self.refund_to_intents(signer_id, d.as_yoctonear(), 0, "closed_hash");
        }
        if !self.created.insert(account.clone()) {
            return self.refund_to_intents(signer_id, d.as_yoctonear(), 0, "exists");
        }
        let init = OwnerAuthInit { kind: p.kind, home: p.home };
        let c = Create {
            owner: &signer_id,
            account: &account,
            keys: m.device_public_keys,
            caps: m.caps,
            automation: m.automation.as_ref(),
            follow: m.follow,
            approve_builder: m.approve_builder.as_ref(),
            deposit: d,
            owner_auth: Some(&init),
        };
        self.create_batch(c)
            .then(
                Self::ext(env::current_account_id())
                    .with_static_gas(GAS_ON_CREATE_INTENTS)
                    .with_unused_gas_weight(0)
                    .on_create_intents(signer_id, account, U128(d.as_yoctonear())),
            )
            .detach();
    }

    #[private]
    pub fn on_create_intents(&mut self, owner: AccountId, account: AccountId, deposit: U128) {
        if near_sdk::is_promise_success() {
            env::storage_remove(&closed_key(&account));
            event("account_created", serde_json::json!({ "owner": owner, "account": account }));
            allocation_settled(&account, true);
            return;
        }
        event("create_failed", serde_json::json!({ "owner": owner, "account": account }));
        allocation_settled(&account, false);
        self.created.remove(&account);
        self.refund_to_intents(owner, deposit.0, 0, "create_failed");
    }

    /// Result of the wrap batch (`near_deposit` + `ft_transfer_call`, whose value is the amount
    /// intents used). Whatever intents did not take is owed (`fo`); never panics.
    #[private]
    pub fn on_refund(
        &mut self,
        owner: AccountId,
        near: U128,
        wnear: U128,
        #[callback_result] used: Result<U128, PromiseError>,
    ) {
        let total = near.0.saturating_add(wnear.0);
        let owed = match used {
            // the batch ran: all of it is wNEAR now; intents returned `total - used`
            Ok(u) => Owed { near: U128(0), wnear: U128(total.saturating_sub(u.0.min(total))) },
            // the batch reverted as a whole: `near` is native again, `wnear` still wrapped
            Err(_) => Owed { near, wnear },
        };
        if owed.near.0 == 0 && owed.wnear.0 == 0 {
            return;
        }
        let key = owed_key(&owner);
        let mut o: Owed = read(&key).unwrap_or_default();
        // 1.4.0: native NEAR held for a refund is never spent on a config allocation
        set_owed_near(owed_near().saturating_add(owed.near.0));
        o.near = U128(o.near.0.saturating_add(owed.near.0));
        o.wnear = U128(o.wnear.0.saturating_add(owed.wnear.0));
        write(&key, &o);
        event(
            "refund_owed",
            serde_json::json!({ "owner": owner, "amount": U128(owed.near.0 + owed.wnear.0) }),
        );
    }

    /// Anyone may resend an owed refund; it can only go to `owner`'s intents balance.
    pub fn retry_refund(&mut self, owner: AccountId) {
        let key = owed_key(&owner);
        let o: Owed = read(&key).unwrap_or_else(|| env::panic_str("E_NOTHING_OWED"));
        env::storage_remove(&key);
        set_owed_near(owed_near().saturating_sub(o.near.0));
        self.refund_to_intents(owner, o.near.0, o.wnear.0, "retry");
    }

    pub fn get_owed(&self, owner: AccountId) -> Owed {
        read(&owed_key(&owner)).unwrap_or_default()
    }

    /// Whether a verified creation for (`owner`, `msg`) is waiting for `on_auth`.
    pub fn has_pending(&self, owner: AccountId, msg: String) -> bool {
        env::storage_has_key(&pending_key(owner.as_str(), &msg))
    }

    pub fn get_signed_config(&self) -> SignedConfig {
        SignedConfig {
            verifier: self.verifier(),
            signed_code: self.signed_code(),
            pending_deposit: U128(PENDING_DEPOSIT.as_yoctonear()),
            min_auth_gas: U64(auth_gas(self.code_kind(), &self.dexes(), true).as_gas()),
        }
    }

    /// Account code hashes the factory approves for owner-signed upgrades (spec §14): the
    /// configured code hash while it is flagged 1.6.0+ (`signed_code`), else none.
    pub fn get_approved_code_hashes(&self) -> Vec<Base58CryptoHash> {
        let (code_hash, signed) = self.effective_code();
        if signed {
            vec![code_hash]
        } else {
            vec![]
        }
    }

    pub fn account_for(&self, owner: AccountId) -> AccountId {
        let h = env::sha256_array(owner.as_bytes());
        let mut name = String::with_capacity(17 + 64);
        for b in &h[..8] {
            name.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
            name.push(char::from_digit((b & 15) as u32, 16).unwrap_or('0'));
        }
        name.push('.');
        name.push_str(env::current_account_id().as_str());
        name.parse().unwrap_or_else(|_| env::panic_str("E_ACCOUNT_ID"))
    }

    /// 0.2 NEAR + 0.5 NEAR per DCL-kind allowlisted DEX (v1.2). 1.4.0 (plan §5.13 LR9): the DCL
    /// part only while the effective code registers on DCL at `init`: 1.6.0 code. Platform-kind
    /// code (trading-account 1.7.0+) never does (DCL240-1), lazy or not. The platform config never
    /// raises it: the factory pays the allocation (§7.1 L6).
    pub fn min_funding(&self) -> NearToken {
        let kind = self.code_kind();
        if kind.platform || kind.lazy {
            return MIN_FUNDING;
        }
        let n = self.dexes().iter().filter(|d| matches!(d.kind, DexKind::RheaDcl)).count() as u128;
        MIN_FUNDING.saturating_add(DCL_REGISTRATION.saturating_mul(n))
    }

    /// 1.4.0: what accounts on the effective code hash do at `init` (`set_code_hash`'s
    /// `code_kind`; a hash set without one is neither).
    pub fn get_code_kind(&self) -> CodeKind {
        self.code_kind()
    }

    /// 1.4.0: what the factory paid `account` for its config allocation and has not had back
    /// (None: nothing outstanding).
    pub fn get_allocation(&self, account: AccountId) -> Option<U128> {
        read_u128(&alloc_key(&account)).map(U128)
    }

    /// 1.4.0 (UNR-D-01 2A): caller-funded config allocation for an account this factory created,
    /// which asks through its `request_allocation`: only `account_for(owner)` itself, once while it
    /// holds an allocation record (`E_ALLOCATED`). Never spends factory treasury: requires an attached
    /// deposit of at least `ALLOCATION_BYTES` of storage. If `attached < amount`, refunds any
    /// attached deposit, emits `allocation_deferred` and returns `None`. If `attached >= amount`,
    /// forwards `attached` to `receive_allocation` and records `alloc_key` with `0u128` (zero
    /// factory treasury owed).
    #[payable]
    pub fn allocate_config(&mut self, owner: AccountId) -> Option<Promise> {
        let account = env::predecessor_account_id();
        if account != self.account_for(owner.clone()) {
            env::panic_str("E_NOT_ACCOUNT");
        }
        let key = alloc_key(&account);
        if env::storage_has_key(&key) {
            env::panic_str("E_ALLOCATED");
        }
        let amount = ALLOCATION_BYTES.saturating_mul(env::storage_byte_cost().as_yoctonear());
        let attached = env::attached_deposit().as_yoctonear();
        if attached < amount {
            if attached > 0 {
                Promise::new(account.clone()).transfer(NearToken::from_yoctonear(attached)).detach();
            }
            event("allocation_deferred", serde_json::json!({ "owner": owner, "account": account }));
            return None;
        }
        env::storage_write(&key, &0u128.to_le_bytes());
        Some(
            Promise::new(account.clone())
                .function_call(
                    "receive_allocation".to_string(),
                    b"{}".to_vec(),
                    NearToken::from_yoctonear(attached),
                    GAS_RECEIVE_ALLOCATION,
                )
                .then(
                    Self::ext(env::current_account_id())
                        .with_static_gas(GAS_ON_ALLOCATED)
                        .with_unused_gas_weight(0)
                        .on_allocated(account, U128(attached)),
                ),
        )
    }

    /// `allocate_config`'s callback: a failed `receive_allocation` returned the payment to the
    /// factory, so the record goes and any caller-funded deposit (`amount - owed`) is refunded to
    /// `account` so it may ask again.
    #[private]
    pub fn on_allocated(&mut self, account: AccountId, amount: U128) {
        let ok = near_sdk::is_promise_success();
        if !ok {
            let key = alloc_key(&account);
            let owed = read_u128(&key).unwrap_or(0);
            env::storage_remove(&key);
            // Under 2A, `alloc_key` stores 0 (caller-funded); pre-2A records store > 0 (treasury-funded).
            let refund = amount.0.saturating_sub(owed);
            if refund > 0 {
                Promise::new(account.clone()).transfer(NearToken::from_yoctonear(refund)).detach();
            }
        }
        let ev = if ok { "allocation_paid" } else { "allocation_failed" };
        event(ev, serde_json::json!({ "account": account, "amount": amount }));
    }

    /// 1.4.0 (UNR-D-01 2A, UNR-D-29): an account this factory created (`account_for(owner)` itself)
    /// says it is closing. Enforces repayment of any legacy allocation record (`E_REPAY_ALLOCATION`)
    /// before removing `created` or `alloc_key`, and records `sha256(owner)` under `closed_key`
    /// so only `owner` may recreate the subaccount. Event `account_closed{owner, account, returned, paid}`.
    #[payable]
    pub fn on_account_closed(&mut self, owner: AccountId) {
        let account = env::predecessor_account_id();
        if account != self.account_for(owner.clone()) {
            env::panic_str("E_NOT_ACCOUNT");
        }
        let key = alloc_key(&account);
        let paid_opt = read_u128(&key);
        let paid = paid_opt.unwrap_or(0);
        let returned = env::attached_deposit().as_yoctonear();
        if returned < paid {
            env::panic_str("E_REPAY_ALLOCATION");
        }
        self.created.remove(&account);
        env::storage_remove(&key);
        env::storage_write(&closed_key(&account), &env::sha256_array(owner.as_bytes()));
        event(
            "account_closed",
            serde_json::json!({
                "owner": owner, "account": account,
                "returned": U128(returned), "paid": paid_opt.map(U128),
            }),
        );
    }

    pub fn get_config(&self) -> FactoryConfig {
        FactoryConfig {
            admin: self.admin.clone(),
            code_hash: self.effective_code().0,
            fee_config: self.fee(),
            dex_allowlist: self.dexes(),
            wrap: self.wrap.clone(),
        }
    }

    /// 1.3.1 (WP7): PROPOSES the factory's own next code (admin, 1 yocto). 1.4.0: appliable as
    /// soon as its bytes are staged (no wait; `eta_ns` is the proposal's time). A new proposal
    /// replaces a pending one and drops its staged bytes.
    #[payable]
    pub fn propose_factory_code(&mut self, code_hash: Base58CryptoHash) {
        self.assert_admin();
        env::storage_remove(KEY_LEVER_CODE);
        let p = PendingFactoryCode { code_hash, eta_ns: U64(env::block_timestamp()) };
        write(KEY_LEVER_PENDING, &p);
        event("factory_code_proposed", serde_json::json!(p));
    }

    /// 1.3.1 (WP7): drops the pending factory code and its staged bytes (admin, 1 yocto).
    #[payable]
    pub fn cancel_factory_code(&mut self) {
        self.assert_admin();
        let p: PendingFactoryCode = read(KEY_LEVER_PENDING).unwrap_or_else(|| env::panic_str("E_NO_PENDING"));
        env::storage_remove(KEY_LEVER_PENDING);
        env::storage_remove(KEY_LEVER_CODE);
        event("factory_code_cancelled", serde_json::json!({ "code_hash": p.code_hash }));
    }

    /// 1.3.1 (WP7): stores the proposed code's bytes (anyone; the raw call input is the wasm).
    /// They must hash to the proposal, only once; the attached deposit pays their storage and
    /// the excess goes back to the caller.
    #[payable]
    pub fn stage_factory_code(&mut self) {
        let p: PendingFactoryCode = read(KEY_LEVER_PENDING).unwrap_or_else(|| env::panic_str("E_NO_PENDING"));
        if env::storage_has_key(KEY_LEVER_CODE) {
            env::panic_str("E_STAGED");
        }
        let code = env::input().unwrap_or_default();
        if Base58CryptoHash::from(env::sha256_array(&code)) != p.code_hash {
            env::panic_str("E_CODE_HASH");
        }
        let before = env::storage_usage();
        env::storage_write(KEY_LEVER_CODE, &code);
        let grown = env::storage_usage().saturating_sub(before);
        let cost = env::storage_byte_cost().saturating_mul(u128::from(grown));
        let deposit = env::attached_deposit();
        if deposit < cost {
            env::panic_str("E_DEPOSIT");
        }
        let refund = deposit.saturating_sub(cost);
        if !refund.is_zero() {
            Promise::new(env::predecessor_account_id()).transfer(refund).detach();
        }
        event(
            "factory_code_staged",
            serde_json::json!({ "code_hash": p.code_hash, "bytes": code.len(), "storage": U128(cost.as_yoctonear()), "eta_ns": p.eta_ns }),
        );
    }

    /// 1.3.1 (WP7): anyone, once the proposal's bytes are staged: one batch on this account,
    /// `DeployContract(staged)` then the NEW code's `migrate_factory`.
    /// It changes no state itself, so a failed batch (which reverts the deploy too) can be
    /// retried; `migrate_factory` clears the proposal and the bytes.
    pub fn apply_factory_code(&mut self) -> Promise {
        let p: PendingFactoryCode = read(KEY_LEVER_PENDING).unwrap_or_else(|| env::panic_str("E_NO_PENDING"));
        let code = env::storage_read(KEY_LEVER_CODE).unwrap_or_else(|| env::panic_str("E_NOT_STAGED"));
        if env::prepaid_gas() < MIN_APPLY_GAS {
            env::panic_str("E_GAS");
        }
        event(
            "factory_code_apply_scheduled",
            serde_json::json!({ "code_hash": p.code_hash, "from": FACTORY_VERSION }),
        );
        let args =
            serde_json::json!({ "from": FACTORY_VERSION, "code_hash": p.code_hash }).to_string().into_bytes();
        Promise::new(env::current_account_id()).deploy_contract(code).function_call_weight(
            "migrate_factory".to_string(),
            args,
            NearToken::from_yoctonear(0),
            GAS_MIGRATE_FACTORY,
            GasWeight(1),
        )
    }

    /// 1.3.1 (WP7): runs in the NEW code, inside `apply_factory_code`'s batch (`#[private]`).
    /// Hands over only from a version it accepts and only for the pending proposal of exactly
    /// this hash; anything else panics, which reverts the deploy in the same receipt
    /// (a `cancel_factory_code` or a second apply that landed in between).
    #[private]
    pub fn migrate_factory(&mut self, from: String, code_hash: Base58CryptoHash) {
        if !MIGRATE_FROM.contains(&from.as_str()) {
            env::panic_str("E_MIGRATE_FROM");
        }
        let p: PendingFactoryCode = read(KEY_LEVER_PENDING).unwrap_or_else(|| env::panic_str("E_NO_PENDING"));
        if p.code_hash != code_hash {
            env::panic_str("E_CODE_HASH");
        }
        env::storage_remove(KEY_LEVER_PENDING);
        env::storage_remove(KEY_LEVER_CODE);
        platform::seed_compiled_tables();
        event(
            "factory_code_applied",
            serde_json::json!({ "from": from, "to": FACTORY_VERSION, "code_hash": code_hash }),
        );
    }

    /// 1.3.1 (WP7): this code's version, the pending factory code and whether it is staged.
    pub fn get_factory_code_state(&self) -> FactoryCodeState {
        FactoryCodeState {
            version: FACTORY_VERSION.to_string(),
            pending: read(KEY_LEVER_PENDING),
            staged: env::storage_has_key(KEY_LEVER_CODE),
            lever_timelock_ns: U64(0),
        }
    }
}

impl Factory {
    fn assert_admin(&self) {
        if env::predecessor_account_id() != self.admin {
            env::panic_str("E_NOT_ADMIN");
        }
        near_sdk::assert_one_yocto();
    }

    /// The effective verifier: a pending proposal past its eta wins (lazily), else the stored one.
    fn verifier(&self) -> AccountId {
        if let Some(p) =
            read::<PendingVerifier>(KEY_PENDING_VERIFIER).filter(|p| p.eta_ns.0 <= env::block_timestamp())
        {
            return p.verifier;
        }
        env::storage_read(KEY_VERIFIER)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| DEFAULT_VERIFIER.parse().unwrap_or_else(|_| env::panic_str("E_VERIFIER")))
    }

    fn signed_code(&self) -> bool {
        self.effective_code().1
    }

    fn pending_admin(&self) -> Option<AccountId> {
        env::storage_read(KEY_PENDING_ADMIN)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.parse().ok())
    }

    /// The code new accounts get and its signed flag: a pending proposal past its eta wins
    /// (read lazily, no poke needed), else the stored pair.
    fn effective_code(&self) -> (Base58CryptoHash, bool) {
        match read::<PendingCode>(KEY_PENDING_CODE) {
            Some(p) if p.eta_ns.0 <= env::block_timestamp() => (p.code_hash, p.signed_code),
            _ => (self.code_hash, env::storage_read(KEY_SIGNED_CODE).is_some_and(|b| b == [1])),
        }
    }

    /// Writes an effective (past-eta) proposal into the stored pair (admin calls only).
    fn settle_code(&mut self) {
        if let Some(p) = read::<PendingCode>(KEY_PENDING_CODE) {
            if p.eta_ns.0 <= env::block_timestamp() {
                self.code_hash = p.code_hash;
                env::storage_write(KEY_SIGNED_CODE, &[u8::from(p.signed_code)]);
                env::storage_remove(KEY_PENDING_CODE);
                env::storage_remove(KEY_REVOKED_CODE); // a new effective proposal lifts a revoke
            }
        }
    }

    /// `settle_code` plus the allowlist / fee proposals (admin calls only).
    fn settle(&mut self) {
        self.settle_code();
        let now = env::block_timestamp();
        if let Some(p) = read::<PendingDexes>(KEY_PENDING_DEXES).filter(|p| p.eta_ns.0 <= now) {
            self.dex_allowlist = p.dex_allowlist;
            env::storage_remove(KEY_PENDING_DEXES);
        }
        if let Some(p) = read::<PendingFee>(KEY_PENDING_FEE).filter(|p| p.eta_ns.0 <= now) {
            self.fee_config = p.fee_config;
            env::storage_remove(KEY_PENDING_FEE);
        }
        if let Some(p) = read::<PendingVerifier>(KEY_PENDING_VERIFIER).filter(|p| p.eta_ns.0 <= now) {
            env::storage_write(KEY_VERIFIER, p.verifier.as_bytes());
            env::storage_remove(KEY_PENDING_VERIFIER);
            event("verifier_set", serde_json::json!({ "verifier": p.verifier }));
        }
    }

    /// 1.4.0: an admin change is effective at its own call (the multisig decides; nothing waits).
    fn eta(&self) -> u64 {
        env::block_timestamp()
    }

    /// The allowlist new accounts get: an effective proposal wins (lazily).
    fn dexes(&self) -> Vec<Dex> {
        match read::<PendingDexes>(KEY_PENDING_DEXES) {
            Some(p) if p.eta_ns.0 <= env::block_timestamp() => p.dex_allowlist,
            _ => self.dex_allowlist.clone(),
        }
    }

    fn fee(&self) -> FeeConfig {
        match read::<PendingFee>(KEY_PENDING_FEE) {
            Some(p) if p.eta_ns.0 <= env::block_timestamp() => p.fee_config,
            _ => self.fee_config.clone(),
        }
    }

    /// Paused, unless a proposed resume is past its eta.
    fn creation_paused(&self) -> bool {
        match read::<Option<u64>>(KEY_PAUSED) {
            None => false,
            Some(None) => true,
            Some(Some(eta)) => eta > env::block_timestamp(),
        }
    }

    /// The revoked hash while it is still the creation code (an effective proposal lifts it).
    fn revoked_code(&self) -> Option<Base58CryptoHash> {
        let r: Base58CryptoHash = read(KEY_REVOKED_CODE)?;
        let pending_effective =
            read::<PendingCode>(KEY_PENDING_CODE).is_some_and(|p| p.eta_ns.0 <= env::block_timestamp());
        (!pending_effective && r == self.code_hash).then_some(r)
    }

    /// Creation (either door) is open: not paused (`E_PAUSED`), not on revoked code
    /// (`E_CODE_REVOKED`).
    fn check_open(&self) -> Result<(), &'static str> {
        if self.creation_paused() {
            return Err("E_PAUSED");
        }
        if self.revoked_code().is_some() {
            return Err("E_CODE_REVOKED");
        }
        Ok(())
    }

    /// Spec §7.3 step 1-2 (no writes).
    fn verify_create(&self, signed: &MultiPayload) -> Result<Verified, &'static str> {
        self.check_open()?;
        if !self.signed_code() {
            return Err("E_CODE_NOT_SIGNED"); // a pre-1.6.0 account would ignore owner_auth
        }
        if matches!(signed, MultiPayload::MlDsa65 { .. } | MultiPayload::Hybrid { .. }) {
            return Err(owner_auth::E_PAYLOAD);
        }
        let body = owner_auth::parse_intents::<Vec<CreateIntent>>(signed)?;
        let key = owner_auth::verify(signed)?;
        let owner_kind = key.classical_kind().ok_or(owner_auth::E_SIG)?;
        let implicit_id = key.classical_implicit_id().ok_or(owner_auth::E_SIG)?;
        // creation is by the implicit classical key only (the factory cannot read intents' added keys)
        if body.signer_id != implicit_id {
            return Err("E_NOT_OWNER");
        }
        if body.verifying_contract != self.verifier().as_str() {
            return Err("E_VERIFYING_CONTRACT");
        }
        owner_auth::check_deadline(
            body.deadline_ns,
            env::block_timestamp(),
            owner_auth::OWNER_PAYLOAD_TTL_NS,
        )?;
        let [CreateIntent::AuthCall { contract_id, msg, attached_deposit, min_gas }] =
            <[CreateIntent; 1]>::try_from(body.items).map_err(|_| "E_INTENT")?;
        if contract_id != env::current_account_id()
            || attached_deposit.0 < self.min_funding().as_yoctonear()
            || min_gas.0 < MIN_AUTH_GAS.as_gas()
        {
            return Err("E_INTENT");
        }
        let m = parse_create_msg(&msg)?;
        // 1.4.0: only what the code honours, with the gas its `init` needs
        let kind = self.code_kind();
        check_kind(kind, m.automation.as_ref(), m.follow, m.approve_builder.as_ref())?;
        if min_gas.0 < auth_gas(kind, &self.dexes(), m.automation.is_some()).as_gas() {
            return Err("E_INTENT");
        }
        let owner: AccountId = body.signer_id.parse().map_err(|_| "E_NOT_OWNER")?;
        let account = self.account_for(owner.clone());
        check_builder(m.approve_builder.as_ref(), &account)?;
        check_closed_owner(&account, &owner)?;
        if self.created.contains(&account) {
            return Err("E_EXISTS");
        }
        Ok(Verified {
            owner,
            account,
            kind: owner_kind,
            home: owner_auth::home_for(signed.standard()),
            deadline_ns: body.deadline_ns,
            nonce: body.nonce,
            deposit: attached_deposit.0,
            msg,
        })
    }

    /// The account-creation batch both paths use: create, fund (minus the `created` entry's
    /// storage), global code, device keys, `init`. 1.4.0: on platform-kind code the factory adds the
    /// config allocation from its own balance (above its floor; else `allocation_deferred`) and
    /// `init` gets the effective config, what was paid and the owner's `follow`; `init`'s gas comes
    /// from the code kind, the allowlist and the automation install (X-03).
    fn create_batch(&self, c: Create) -> Promise {
        let caps =
            c.caps.unwrap_or(Caps { max_trade_yocto: U128(UNLIMITED), daily_cap_yocto: U128(UNLIMITED) });
        // LookupSet record: key = prefix(1) + borsh(AccountId) (4 + len), empty value, plus the
        // protocol's 40 bytes per storage record.
        let entry_bytes = 1 + 4 + c.account.as_str().len() as u128 + 40;
        let entry_cost = env::storage_byte_cost().saturating_mul(entry_bytes);
        let deposit = c.deposit.saturating_sub(entry_cost);
        let (fee_config, dex_allowlist, code_hash) = (self.fee(), self.dexes(), self.effective_code().0);
        let kind = self.code_kind();
        let platform = if kind.platform { self.platform_init() } else { None };
        let paid = platform.as_ref().map_or(0, |p| p.paid.0);
        let args = serde_json::to_vec(&InitArgs {
            owner: c.owner,
            fee_config: &fee_config,
            caps: &caps,
            dex_allowlist: &dex_allowlist,
            wrap: &self.wrap,
            automation: c.automation,
            owner_auth: c.owner_auth,
            code_hash,
            platform,
            follow: if kind.platform { c.follow } else { None },
            approve_builder: if kind.platform { c.approve_builder } else { None },
        })
        .unwrap_or_else(|_| env::panic_str("E_JSON"));
        let mut batch = Promise::new(c.account.clone())
            .create_account()
            .transfer(deposit.saturating_add(NearToken::from_yoctonear(paid)))
            .use_global_contract(code_hash);
        for k in c.keys {
            batch =
                batch.add_access_key_allowance(k, Allowance::Unlimited, c.account.clone(), DEVICE_METHODS);
        }
        let gas = init_gas(kind, &dex_allowlist, c.automation.is_some());
        batch.function_call("init", args, NearToken::from_yoctonear(0), gas)
    }

    /// 1.4.0 (UNR-D-01 2A): the platform part of a platform-kind `init`: always returns the init read
    /// with `paid: 0` (zero factory treasury subsidy; the newly created account self-funds its config
    /// storage from its own creation deposit).
    fn platform_init(&self) -> Option<PlatformInit> {
        let (config, _atoms) = platform::init_read();
        Some(PlatformInit { config, paid: U128(0) })
    }

    /// 1.4.0: the effective code's kind (bound to its hash: a hash set without one is neither).
    fn code_kind(&self) -> CodeKind {
        let h = self.effective_code().0;
        read::<(Base58CryptoHash, CodeKind)>(KEY_CODE_KIND)
            .filter(|(k, _)| *k == h)
            .map(|(_, k)| k)
            .unwrap_or_default()
    }

    /// Sends `near` (wrapped first) + `wnear` to `owner`'s balance at the verifier, as one wrap
    /// batch (atomic: a failing transfer also undoes the wrap), then `on_refund`. Never panics.
    fn refund_to_intents(&mut self, owner: AccountId, near: u128, wnear: u128, reason: &str) {
        let total = near.saturating_add(wnear);
        event(
            "create_refunded",
            serde_json::json!({ "owner": owner, "amount": U128(total), "reason": reason }),
        );
        if total == 0 {
            return;
        }
        let transfer = serde_json::json!({
            "receiver_id": self.verifier(), "amount": U128(total), "msg": owner,
        });
        let mut batch = Promise::new(self.wrap.clone());
        if near > 0 {
            batch = batch.function_call(
                "near_deposit",
                b"{}".to_vec(),
                NearToken::from_yoctonear(near),
                GAS_WRAP_DEPOSIT,
            );
        }
        batch
            .function_call(
                "ft_transfer_call",
                serde_json::to_vec(&transfer).unwrap_or_default(),
                NearToken::from_yoctonear(1),
                GAS_REFUND_TRANSFER,
            )
            .then(
                Self::ext(env::current_account_id())
                    .with_static_gas(GAS_ON_REFUND)
                    .with_unused_gas_weight(0)
                    .on_refund(owner, U128(near), U128(wnear)),
            )
            .detach();
    }
}
#[cfg(test)]
mod tests_v13;

#[cfg(test)]
mod tests_v131;

#[cfg(test)]
mod tests_v140;

#[cfg(test)]
mod tests {
    use super::*;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::testing_env;

    fn factory_at(id: &str) -> Factory {
        testing_env!(VMContextBuilder::new().current_account_id(id.parse().unwrap()).build());
        Factory::new(
            "admin.near".parse().unwrap(),
            [7u8; 32].into(),
            FeeConfig { fee_bps: 100, fee_recipient: "fees.near".parse().unwrap() },
            vec![],
            "wrap.near".parse().unwrap(),
            None,
        )
    }

    /// v1.4.5 (INV-69): E_ACCOUNT_ID. `account_for` = 16 hex + "." + factory id, always a valid
    /// account id while the factory id is <= 47 chars (64 - 17); any owner id works.
    #[test]
    fn inv69_account_for_valid_up_to_47_char_factory() {
        let f = factory_at(&format!("{}.near", "f".repeat(42))); // 47 chars
        for owner in [
            "a.near",
            "owner.near",
            &"9".repeat(64),
            "x.y.z.tg",
            "0000000000000000000000000000000000000000000000000000000000000000",
        ] {
            let a = f.account_for(owner.parse().unwrap());
            assert_eq!(a.as_str().len(), 17 + 47);
        }
    }

    /// A factory account id of 48+ chars makes every name too long: E_ACCOUNT_ID (a deploy-config
    /// condition, checked by contracts/scripts/check-factory.sh's pinned factory id in practice).
    #[test]
    fn inv69_account_for_rejects_overlong_factory_id() {
        let f = factory_at(&format!("{}.near", "f".repeat(43))); // 48 chars
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            f.account_for("a.near".parse().unwrap())
        }));
        let e = r.expect_err("expected E_ACCOUNT_ID");
        let m = e.downcast_ref::<String>().cloned().unwrap_or_default();
        assert!(m.contains("E_ACCOUNT_ID"), "{m}");
    }
}
