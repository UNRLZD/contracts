//! The platform config model (plan §3.4-§3.5, §5.15 `cosign`): sections, the 15 limits, the
//! feature bits, the venue spec, the fixed `oneclick` / `home` slots and the per-account fee
//! records. Pure: no env access, so every rule is unit tested natively.
//!
//! Every follow-section setting is an *atom* (`ItemKey` -> `Val`); the sync compares the applied
//! atom with the published one and classifies the change with `direction` (plan §3.1): narrowing
//! applies at once, widening waits (72 h, a fee raise 30 days), a change that mixes both is split
//! (`Dir::Split`). An absent atom is its compiled default (`default_val`), so an absent record or
//! section is the compiled default and `migrate` writes nothing (U4).
use crate::msg::DexKind;
use crate::venues::tax::TaxKind;
use crate::Dex;
use near_sdk::json_types::{U128, U64};
use near_sdk::{near, AccountId};

pub const ONE_NEAR: u128 = 1_000_000_000_000_000_000_000_000;
pub const HOUR_NS: u64 = 3_600 * 1_000_000_000;
/// Plan §3.5 `fee`: a fee raise waits 30 days (a notice promise to users, T3; every other widening applies at once,
/// the owner's real-time rule, T2).
pub const FEE_RAISE_DELAY_NS: u64 = 30 * 24 * HOUR_NS;

// ---------------------------------------------------------------- sections

pub const S_VENUES: u8 = 0;
pub const S_TAXED: u8 = 1;
pub const S_LIMITS: u8 = 2;
pub const S_FEATURES: u8 = 3;
pub const S_FEE: u8 = 4;
pub const S_RELAYER: u8 = 5;
pub const S_ONECLICK: u8 = 6;
pub const S_HOME: u8 = 7;
pub const S_COSIGN: u8 = 8;
pub const N_SECTIONS: usize = 9;
pub const SECTIONS: [&str; N_SECTIONS] =
    ["venues", "taxed", "limits", "features", "fee", "relayer", "oneclick", "home", "cosign"];

/// Plan revision 21 (§3.5): the stop ladder's step widths, read only by the off-chain checkers;
/// the TA skips this section silently (no refusal, nothing stored).
pub const OFFCHAIN_FIRE_TERMS: &str = "fire_terms";

pub fn section_code(name: &str) -> Option<u8> {
    SECTIONS.iter().position(|s| *s == name).map(|i| i as u8)
}

/// Owner-accept sections never apply by follow (plan §3.5); they live in `pc`'s fixed slots.
pub fn is_owner_accept(s: u8) -> bool {
    s == S_ONECLICK || s == S_HOME
}

/// The sections a carried consent (`accept` riding in any owner signature) may apply (plan §3.3
/// `oa`, §3.5 `relayer` and `cosign`; review m7): the owner-accept sections and the follow sections
/// whose additions reach follow-off accounts that way. An explicit accept may name any section.
pub fn consent_carried(s: u8) -> bool {
    matches!(s, S_ONECLICK | S_HOME | S_RELAYER | S_COSIGN)
}

// ---------------------------------------------------------------- pages (C70-77, C70-44)

/// The compiled page namespace (docs/contracts/ta-170-config-pages.md §1.3, CTO ruling Q10): the base venue
/// patches, 8 overlay pages of 28 indices, the 7 unpaged sections, 4 relayer pages of 56 slots. A page is
/// applied whole; a page the read doesn't carry is unread (its applied atoms, pending items and consent stay).
pub const N_OVERLAY_PAGES: usize = 8;
pub const OVERLAY_PAGE_IDX: usize = OVERLAY_SLOTS / N_OVERLAY_PAGES;
pub const N_RELAYER_PAGES: usize = 4;
pub const RELAYER_PAGE_SLOTS: usize = 56;
pub const PG_VENUES: u8 = 0;
pub const PG_OVERLAY: u8 = 1;
pub const PG_TAXED: u8 = 9;
pub const PG_LIMITS: u8 = 10;
pub const PG_FEATURES: u8 = 11;
pub const PG_FEE: u8 = 12;
pub const PG_ONECLICK: u8 = 13;
pub const PG_HOME: u8 = 14;
pub const PG_COSIGN: u8 = 15;
pub const PG_RELAYER: u8 = 16;
pub const N_PAGES: usize = 20;
pub const PAGES: [&str; N_PAGES] = [
    "venues",
    "venues:0",
    "venues:1",
    "venues:2",
    "venues:3",
    "venues:4",
    "venues:5",
    "venues:6",
    "venues:7",
    "taxed",
    "limits",
    "features",
    "fee",
    "oneclick",
    "home",
    "cosign",
    "relayer:0",
    "relayer:1",
    "relayer:2",
    "relayer:3",
];
/// One bit per page.
pub const ALL_PAGES: u32 = (1 << N_PAGES) - 1;
pub const OVERLAY_PAGES: u32 = ((1 << N_OVERLAY_PAGES) - 1) << PG_OVERLAY;
pub const RELAYER_PAGES: u32 = ((1 << N_RELAYER_PAGES) - 1) << PG_RELAYER;
/// The 8 pages that can narrow (`init` always carries them, §4): every page but the additive families.
pub const NARROWING_PAGES: u32 = ALL_PAGES & !OVERLAY_PAGES & !RELAYER_PAGES;
const _: () = assert!(OVERLAY_PAGE_IDX * N_OVERLAY_PAGES == OVERLAY_SLOTS);
const _: () = assert!(PG_RELAYER as usize + N_RELAYER_PAGES == N_PAGES);

pub fn page_code(name: &str) -> Option<u8> {
    PAGES.iter().position(|p| *p == name).map(|i| i as u8)
}

/// The section a page's text is read as.
pub fn page_section(pg: u8) -> u8 {
    match pg {
        0..=8 => S_VENUES,
        9 => S_TAXED,
        10 => S_LIMITS,
        11 => S_FEATURES,
        12 => S_FEE,
        13 => S_ONECLICK,
        14 => S_HOME,
        15 => S_COSIGN,
        _ => S_RELAYER,
    }
}

/// The page of an unpaged section's atoms (venues and relayer atoms are paged by index: `overlay_page`,
/// `relayer_page`).
pub fn section_page(s: u8) -> u8 {
    match s {
        S_VENUES => PG_VENUES,
        S_TAXED => PG_TAXED,
        S_LIMITS => PG_LIMITS,
        S_FEATURES => PG_FEATURES,
        S_FEE => PG_FEE,
        S_ONECLICK => PG_ONECLICK,
        S_HOME => PG_HOME,
        S_COSIGN => PG_COSIGN,
        _ => PG_RELAYER,
    }
}

/// The overlay page holding overlay index `idx` (`venues:k`: `[28k, 28k + 28)`).
pub fn overlay_page(idx: u8) -> u8 {
    PG_OVERLAY + (idx as usize / OVERLAY_PAGE_IDX).min(N_OVERLAY_PAGES - 1) as u8
}

/// The relayer page holding addition slot `slot` (`relayer:k`: `[32 + 56k, min(32 + 56(k + 1), KEY_SLOTS))`).
pub fn relayer_page(slot: u8) -> u8 {
    let k = (slot as usize).saturating_sub(COMPILED_KEY_SLOTS) / RELAYER_PAGE_SLOTS;
    PG_RELAYER + k.min(N_RELAYER_PAGES - 1) as u8
}

/// The index range a family page holds: overlay indices for `venues:k`, key slots for `relayer:k`.
pub fn page_range(pg: u8) -> std::ops::Range<usize> {
    if (PG_OVERLAY..PG_OVERLAY + N_OVERLAY_PAGES as u8).contains(&pg) {
        let k = (pg - PG_OVERLAY) as usize;
        k * OVERLAY_PAGE_IDX..(k + 1) * OVERLAY_PAGE_IDX
    } else if pg >= PG_RELAYER {
        let k = (pg - PG_RELAYER) as usize;
        let lo = COMPILED_KEY_SLOTS + k * RELAYER_PAGE_SLOTS;
        lo..(lo + RELAYER_PAGE_SLOTS).min(KEY_SLOTS)
    } else {
        0..0
    }
}

// ---------------------------------------------------------------- limits

/// An emergency lever that is off (plan §3.5 `limits`, revision 11).
pub const OFF: u128 = u32::MAX as u128;

pub struct LimitDef {
    pub name: &'static str,
    pub default: u128,
    pub floor: u128,
    pub ceiling: u128,
    /// Live limits are checked at every fire; grandfathered ones only at placement or entry.
    pub live: bool,
}

pub const L_MAX_OPEN_ORDERS: usize = 0;
/// v1.7 (WP6, T15 removed): the slot of the retired `max_order_ttl_days` (an order expires whenever its owner
/// says). Kept so the `px` / `pc` layouts and every other index stay; never a config item (`limit_index`) nor listed.
pub const L_RETIRED_ORDER_TTL: usize = 1;
pub const L_MAX_TRIGGER_META: usize = 2;
pub const L_MAX_LISTED_ROUTES: usize = 3;
pub const L_SWEEP_BATCH: usize = 4;
pub const L_MAX_UNPROVEN_REOPENS: usize = 5;
pub const L_ORDER_FIRES_PER_DAY: usize = 6;
pub const L_MAX_AUTOMATION_ALLOWANCE: usize = 7;
pub const L_GAS_KEY_NONCES: usize = 8;
/// v1.7 (queue-contract Q9, automation-gas.md R1): the slot of the retired `max_gas_fund` (the account never funds a
/// gas key, so no per-op fund bound). Kept, like slot 1, so the `px` / `pc` layouts and every other index stay.
pub const L_RETIRED_GAS_FUND: usize = 9;
pub const L_MAX_QUOTE_DEADLINE_H: usize = 10;
pub const L_CONT_NOOP_PER_DAY: usize = 11;
pub const L_SIDE_DEPOSITS_PER_TARGET: usize = 12;
/// v1.7 (C70-40, P4): the most a builder may charge on top, in tenths of a basis point (`builder.rs`): the owner's
/// "max 1%" (2026-10-18, build/m0-m2 docs/OWNER.md:1446-1447) as the compiled ceiling, a setting below it ("don't
/// hard coded it", OWNER.md:1442-1444; inventory §8 A5). Live: every fire charges at most it.
pub const L_BUILDER_MAX_FEE: usize = 13;
/// v1.7 (C70-40): the most builder approvals an account holds (Hyperliquid's 10, OWNER.md:1480). Checked when an
/// approval is added (grandfathered).
pub const L_MAX_BUILDERS: usize = 14;
/// Rows are appended only: every index above is fixed (`tests::v170_builder::limit_indices_pinned`).
pub const N_LIMITS: usize = 15;

/// Plan §3.5 `limits` (floors >= the 1.6.0 value or the honest need, L4) and the defaults text;
/// `cont_noop_per_day` is 200 (§5.3); slots 1 (T15) and 9 (Q9) are retired. ONE_NEAR amounts
/// are yocto.
pub const LIMITS: [LimitDef; N_LIMITS] = [
    // v1.7 (C70-29, inventory §7 decided 4 Nov): default 256, ceiling 1,024 (measured at 1,024: tests/tests/v170_config.rs)
    LimitDef { name: "max_open_orders", default: 256, floor: 64, ceiling: 1_024, live: false },
    LimitDef { name: "retired_max_order_ttl_days", default: 0, floor: 0, ceiling: 0, live: false },
    LimitDef { name: "max_trigger_meta", default: 512, floor: 256, ceiling: 1_024, live: false },
    LimitDef { name: "max_listed_routes", default: 64, floor: 48, ceiling: 64, live: false },
    LimitDef { name: "sweep_batch", default: 32, floor: 16, ceiling: 64, live: true },
    LimitDef { name: "max_unproven_reopens", default: 5, floor: 3, ceiling: OFF, live: true },
    LimitDef { name: "order_fires_per_day", default: OFF, floor: 1_500, ceiling: OFF, live: true },
    LimitDef {
        name: "max_automation_allowance",
        default: ONE_NEAR,
        floor: ONE_NEAR,
        ceiling: 5 * ONE_NEAR,
        live: true,
    },
    LimitDef { name: "gas_key_nonces", default: 4, floor: 3, ceiling: 16, live: true },
    LimitDef { name: "retired_max_gas_fund", default: 0, floor: 0, ceiling: 0, live: false },
    LimitDef { name: "max_quote_deadline_h", default: 75, floor: 75, ceiling: 168, live: false },
    LimitDef { name: "cont_noop_per_day", default: 200, floor: 100, ceiling: 1_000, live: true },
    LimitDef { name: "side_deposits_per_target", default: 2, floor: 2, ceiling: 8, live: true },
    // v1.7 (C70-40): floor 0 (1.6.0 charged no builder fee: a restriction may switch them off), ceiling 1%
    LimitDef { name: "builder_max_fee", default: 1_000, floor: 0, ceiling: 1_000, live: true },
    // v1.7 (C70-40): floor 10 (the decided count: never lowered under a user), ceiling 64 (measured:
    // tests/tests/v170_builder.rs `builders_at_ceiling`)
    LimitDef { name: "max_builders", default: 10, floor: 10, ceiling: 64, live: false },
];

pub fn limit_index(name: &str) -> Option<usize> {
    LIMITS
        .iter()
        .position(|l| l.name == name)
        .filter(|i| *i != L_RETIRED_ORDER_TTL && *i != L_RETIRED_GAS_FUND)
}

/// S19 / S20: a value past a compiled bound is refused, never clamped.
pub fn check_limit(i: usize, v: u128) -> Result<(), &'static str> {
    let l = &LIMITS[i];
    if v < l.floor {
        Err("under_floor")
    } else if v > l.ceiling {
        Err("over_ceiling")
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------- features

pub const F_INTENTS_ROUTES: u8 = 0;
pub const F_CHAIN_ORDERS: u8 = 1;
pub const F_RELAYER_BUYS: u8 = 2;
pub const F_AUTO_UNWRAP: u8 = 3;
pub const F_VENUE_TOP_UP: u8 = 4;
pub const F_ORDER_REDUCE: u8 = 5;
pub const F_FEE_RECORDS: u8 = 6;
pub const F_ROUTE_ORDERS: u8 = 7;
pub const FEATURES: [&str; 8] = [
    "INTENTS_ROUTES",
    "CHAIN_ORDERS",
    "RELAYER_BUYS",
    "AUTO_UNWRAP",
    "VENUE_TOP_UP",
    "ORDER_REDUCE",
    "FEE_RECORDS",
    "ROUTE_ORDERS",
];
/// The bits this wasm knows. Any other bit is ignored, never an error (K2, the copy-trade slot).
pub const KNOWN_FEATURES: u32 = (1 << FEATURES.len()) - 1;

pub fn feature_known(bit: u32) -> bool {
    bit < 32 && KNOWN_FEATURES & (1 << bit) != 0
}

// ---------------------------------------------------------------- venues

/// Venue indices (plan §3.3 `px`): 0..32 = the account's base table (STATE's allowlist, by
/// position), 32..256 = the platform's append-only overlay index (`idx` + 32).
pub const BASE_SLOTS: usize = 32;
pub const OVERLAY_SLOTS: usize = 224;
pub const VENUE_SLOTS: usize = BASE_SLOTS + OVERLAY_SLOTS;
pub const MAX_PROGRAMS: usize = 8;
pub const MAX_PROGRAM_LEN: usize = 64;
pub const MAX_RULE_IDS: usize = 2;
/// P-02: Plach's compiled program seed.
pub const PLACH_PROGRAM_SEED: &str = "slimedragon.near/xyk";
/// Venue gas patches are TGas; storage top-ups are carried in 10 µN units in `px` (plan §3.3).
pub const TOPUP_UNIT: u128 = 10_000_000_000_000_000_000;
pub const TOPUP_OP_CEILING: u128 = ONE_NEAR / 20; // 0.05 N
pub const TOPUP_OP_PLACH: u128 = ONE_NEAR / 80; // 0.0125 N (P-01)
/// The C-03 leg-2 floor: 0 = the compiled rule only.
pub const LEG2_MIN_DEFAULT: u32 = 0;
/// 5d review nit 5: at most what a Chain's leg 2 can declare (higher would be a hidden switch-off of
/// the venue's relayer leg 2 while the view says `relayer: true`). Composed with the venue's own
/// `max_gas_tgas` too (`Effective::compose`, `VenueSpec::check`). v1.7 (WP3, C3): a Chain is no longer
/// sized on 300 TGas (`MAX_CHAIN_GAS`, from the protocol's 1,000), so a leg 2 may declare its family's
/// ceiling: the largest is Plach's 265 (1.6.0's Chain budget made it 165).
pub const LEG2_MIN_CEILING: u32 = 265;
const _: () = assert!(
    LEG2_MIN_CEILING as u64 + crate::chain::CHAIN_OVERHEAD_TGAS + crate::MIN_SWAP_GAS
        <= crate::chain::MAX_CHAIN_GAS
);

pub struct GasBounds {
    pub default: u32,
    pub floor: u32,
    pub ceiling: u32,
}

/// `max_gas_tgas` per family: the default is 1.6.0's cap; the ceiling is plan §3.4's; the floor is
/// the most the router ever attaches there (packages/trade/src/ops.ts SWAP_GAS_CAP: Rhea 200, DCL
/// 150, Plach 265, Shards 150, curves 250), so a lowered value can never strand a stored order
/// (second-pass M-E; review m3). WP3's gas-fit table replaces these floors if it measures less.
pub fn gas_bounds(k: DexKind) -> GasBounds {
    match k {
        DexKind::RheaClassic => GasBounds { default: 200, floor: 200, ceiling: 250 },
        DexKind::RheaDcl => GasBounds { default: 150, floor: 150, ceiling: 250 },
        DexKind::Plach => GasBounds { default: 265, floor: 265, ceiling: 265 },
        DexKind::ShardsToken => GasBounds { default: 150, floor: 150, ceiling: 250 },
        DexKind::AidolsCurve(_) | DexKind::FactoryCurve(_) | DexKind::TokenCurve(_) | DexKind::Kelytra => {
            GasBounds { default: 250, floor: 250, ceiling: 250 }
        }
        DexKind::Adapter => GasBounds { default: 250, floor: 150, ceiling: 265 },
    }
}

/// V-03 token rule as data (the Vista rule): which tokens trade at a venue. None = one label under
/// the venue id.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TokenRule {
    #[serde(default)]
    pub under: Vec<AccountId>,
    #[serde(default)]
    pub exact: Vec<AccountId>,
}

/// `VenueSpec v1` (plan §3.4), every field concrete. `idx` is the overlay index (None = a base
/// entry, whose family is STATE's); `code_hash` is advisory and never stored (the contract can't
/// read another account's code).
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VenueSpec {
    pub idx: Option<u8>,
    pub family: DexKind,
    pub quote: Option<AccountId>,
    pub token_rule: Option<TokenRule>,
    pub programs: Vec<String>,
    pub orderable: bool,
    pub chain_leg: bool,
    pub relayer: bool,
    pub enabled: bool,
    pub max_gas_tgas: u32,
    pub leg2_min_gas_tgas: u32,
    /// v1.7 (WP6, P-01): the most one `VenueStorageDeposit` may send here (0 = none). P7 removed the
    /// daily window (`storage_top_up_day`, docs/contracts/ta-170-time-rules.md).
    pub storage_top_up_op: U128,
}

impl VenueSpec {
    pub fn default_for(family: DexKind, idx: Option<u8>) -> Self {
        let plach = family == DexKind::Plach;
        VenueSpec {
            idx,
            family,
            quote: None,
            token_rule: None,
            programs: if plach { vec![PLACH_PROGRAM_SEED.to_string()] } else { vec![] },
            orderable: true,
            chain_leg: true,
            relayer: true,
            enabled: true,
            max_gas_tgas: gas_bounds(family).default,
            leg2_min_gas_tgas: LEG2_MIN_DEFAULT,
            storage_top_up_op: U128(if plach { TOPUP_OP_PLACH } else { 0 }),
        }
    }

    /// Strict validation against the compiled bounds (plan §3.4); refused, never clamped.
    pub fn check(&self) -> Result<(), &'static str> {
        let g = gas_bounds(self.family);
        // a leg-2 floor above the entry's own cap can never be met (5d review nit 5)
        if self.max_gas_tgas > g.ceiling
            || self.leg2_min_gas_tgas > LEG2_MIN_CEILING
            || self.leg2_min_gas_tgas > self.max_gas_tgas
        {
            return Err("over_ceiling");
        }
        if self.max_gas_tgas < g.floor {
            return Err("under_floor");
        }
        if self.storage_top_up_op.0 > TOPUP_OP_CEILING {
            return Err("over_ceiling");
        }
        if !self.storage_top_up_op.0.is_multiple_of(TOPUP_UNIT) {
            return Err("invalid");
        }
        if self.idx.is_some_and(|i| i as usize >= OVERLAY_SLOTS) {
            return Err("bad_index");
        }
        // the quote is the Aidols family's; programs are Plach's
        if self.quote.is_some() && !matches!(self.family, DexKind::AidolsCurve(_)) {
            return Err("invalid");
        }
        if !self.programs.is_empty() && self.family != DexKind::Plach {
            return Err("invalid");
        }
        if self.programs.len() > MAX_PROGRAMS || !self.programs.iter().all(|p| program_ok(p)) {
            return Err("invalid");
        }
        if (1..self.programs.len()).any(|i| self.programs[..i].contains(&self.programs[i])) {
            return Err("invalid");
        }
        if let Some(r) = &self.token_rule {
            if r.under.len() > MAX_RULE_IDS || r.exact.len() > MAX_RULE_IDS {
                return Err("invalid");
            }
        }
        Ok(())
    }

    /// The identity fields: any change is a remove + add (plan §3.4).
    pub(crate) fn same_identity(&self, o: &VenueSpec) -> bool {
        self.idx == o.idx
            && self.family == o.family
            && self.quote == o.quote
            && self.token_rule == o.token_rule
    }
}

/// v1.7 (WP5 5e review M2, plan §3.4 "Recovery is never blocked by a disable"): an overlay entry
/// that left the applied table (the publication dropped it, or the remove half of an identity
/// change) stays in `pc` as a recovery-only row with the identity the account's funds and orders
/// met it under. Every flag off, and no restriction or override reaches it (`Effective::all_venues`);
/// recovery, claims and cancels resolve it; it holds its venues against a later overlapping entry
/// (`overlap`); it is replaced when the same id is applied again (at its own index or a new one).
/// Its bytes are fewer than the entry's it replaces, so a removal never needs a deposit.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoneVenue {
    pub idx: u8,
    /// C70-44: the overlay generation `idx` belongs to. A row of an older generation holds no index of the
    /// current one (`Effective::all_venues` gives it a table index past `VENUE_SLOTS`).
    pub gen: u32,
    pub family: DexKind,
    pub quote: Option<AccountId>,
    pub token_rule: Option<TokenRule>,
}

impl GoneVenue {
    /// An overlay entry's recovery row (None for a base entry, which has no `idx`).
    pub fn of(s: &VenueSpec, gen: u32) -> Option<Self> {
        Some(GoneVenue {
            idx: s.idx?,
            gen,
            family: s.family,
            quote: s.quote.clone(),
            token_rule: s.token_rule.clone(),
        })
    }

    /// The row a dispatch reads: the entry's identity, every flag off.
    pub fn spec(&self) -> VenueSpec {
        let mut s = VenueSpec::default_for(self.family, Some(self.idx));
        s.quote = self.quote.clone();
        s.token_rule = self.token_rule.clone();
        (s.enabled, s.orderable, s.chain_leg, s.relayer) = (false, false, false, false);
        s
    }
}

/// A Plach `dex_id`: 1..=64 printable ASCII bytes, no whitespace or quotes.
pub fn program_ok(p: &str) -> bool {
    (1..=MAX_PROGRAM_LEN).contains(&p.len())
        && p.bytes().all(|c| c.is_ascii_graphic() && c != b'"' && c != b'\\')
}

// ---------------------------------------------------------------- taxed

pub const MAX_TAXED: usize = 16;
pub const TAX_VIEW_GAS_MIN: u8 = 5;
pub const TAX_VIEW_GAS_MAX: u8 = 20;

pub fn tax_kind_code(k: TaxKind) -> u8 {
    match k {
        TaxKind::Nearly => 0,
        TaxKind::NearPaid => 1,
        TaxKind::Nucleus => 2,
        TaxKind::Nearrr => 3,
    }
}

pub fn tax_kind_of(c: u8) -> Option<TaxKind> {
    [TaxKind::Nearly, TaxKind::NearPaid, TaxKind::Nucleus, TaxKind::Nearrr].get(c as usize).copied()
}

pub fn tax_kind_name(c: u8) -> &'static str {
    ["Nearly", "NearPaid", "Nucleus", "Nearrr"].get(c as usize).copied().unwrap_or("?")
}

/// The compiled taxed list (venues/tax.rs) at today's view gas (`GAS_TAX_VIEW`).
pub fn compiled_taxed(suffix: &str, kind: u8) -> bool {
    crate::venues::tax::TAXED_FACTORIES.iter().any(|(f, k)| *f == suffix && tax_kind_code(*k) == kind)
}

pub const DEFAULT_TAX_VIEW_GAS: u8 = crate::venues::tax::GAS_TAX_VIEW as u8;

// ---------------------------------------------------------------- relayer, cosign

/// The compiled 1.7.0 shard-key set (both KMS generations, O-09) takes platform key indices
/// 0..32, in this order; additions published by the platform take 32..255 (223 per generation, C70-44: the
/// `relayer:0..3` pages; slot 255 is `roles::NO_SLOT`). Filled at the freeze
/// from the census of live mainnet automation keys (plan §3.5 `relayer`, second-pass #12).
#[cfg(feature = "release")]
pub const COMPILED_RELAYER_KEYS: [&str; 16] = [
    "ed25519:2uQNHGoZ3RsLgknSB8q1PqjUHoqfQSrdWU9K8Jh2ndkR",
    "ed25519:sV1ouXH8JfHSDXUtzpKb9JKJ9vTF75ZDmZ3ujE7dzx8",
    "ed25519:CmkhHqyLuKAJ1EdyXeHG5W8b3iULgdjQeFUkDhNRLiiu",
    "ed25519:HySoayVECozT7vdHTXqC2AyicCoBaU3kwwoDBfZaJXKd",
    "ed25519:4paquMptBGh2yWrApP2T799hy1LU4i95PVtFhjXwBdMA",
    "ed25519:CKofNJc8mK4GHsE6EC6obXSrFb6NKXiZmkesUgxd9i2i",
    "ed25519:7aChYBAnTFY352CEzfKUzje2DTV1qqhDN1GC5dzyw6mM",
    "ed25519:Gaqi3pjehWb8LryJKQiV6yPEiv4SA3jxrr1FgpajNSds",
    "ed25519:7arzc3wM6BFLtF8XwEPFu9LYDtbbS5z21TEBEzj2R46D",
    "ed25519:ecUPHfCs4p68mXxaW3YdvaJaynZyUfwwW6Qf6aFEeK8",
    "ed25519:GyRidXdiZ5ozBLYdojKPHJdNo2kwiBMKRC2v4ow6rNkF",
    "ed25519:34dxpic6Fu7CXeRbfXd9dtUvMicR334fim4cynvKadoW",
    "ed25519:2iA6uuKhTXmrBMtjKA4Rfv113iMcpoabz5NstzTjPdGz",
    "ed25519:K7RmC2ntpnjkmz1g397T6Es7WSoi3J3qbkR8t4hGP5B",
    "ed25519:DEEyZr4zGaF9qa6h1YzZSkzByRBSch3iQ6tWd9sCsQMe",
    "ed25519:tpTnnzFAr7CzfDUbbPr479E8oScmLPsu7XSrBSvMeG1",
];
#[cfg(not(feature = "release"))]
pub const COMPILED_RELAYER_KEYS: [&str; 0] = [];
pub const COMPILED_KEY_SLOTS: usize = 32;
pub const KEY_SLOTS: usize = 255;
/// The bytes of a bit set over the key slots (`px.keys_refused`, `pc.relayer_was`) and of a 2-bit map over them
/// (`po.relayer_ovr`): every width that holds a slot is derived from `KEY_SLOTS`.
pub const KEY_BITS_BYTES: usize = KEY_SLOTS.div_ceil(8);
pub const KEY_OVR_BYTES: usize = KEY_SLOTS.div_ceil(4);
/// C70-44 (ta-170-config-pages.md §3.5): one generation's additions, every slot past the compiled ones.
pub const MAX_RELAYER_ADDS: usize = KEY_SLOTS - COMPILED_KEY_SLOTS;
/// The compiled co-signer set of the relayer role (plan §5.15: three launch keys + the cold
/// recovery key), watcher key indices 0..; filled at the freeze.
#[cfg(feature = "release")]
pub const COMPILED_COSIGN_KEYS: [&str; 4] = [
    "ed25519:DayuX6U7jjhhQfpivsPnngsNa4CyTPb1zaFSXGZneXxh",
    "ed25519:AbFtHXAwzjApaetK3YSfabDv6pJJ2WtJCNmCb4z7NqvV",
    "ed25519:DPijWzBJESb5Kzi3aRQyTxnQ1UbG5UcuuoooBZw6zHwG",
    "ed25519:7JA8eMDQMUPMGPrasNL6yPdcskXH7NtWNrfsyZwd6Qrr",
];
#[cfg(not(feature = "release"))]
pub const COMPILED_COSIGN_KEYS: [&str; 0] = [];
pub const COSIGN_KEY_SLOTS: usize = 64;
pub const MAX_COSIGN_KEYS: usize = 16;
const _: () = assert!(COMPILED_RELAYER_KEYS.len() <= COMPILED_KEY_SLOTS);
const _: () = assert!(COMPILED_KEY_SLOTS + RELAYER_PAGE_SLOTS * N_RELAYER_PAGES >= KEY_SLOTS);
const _: () = assert!(COMPILED_KEY_SLOTS + RELAYER_PAGE_SLOTS * (N_RELAYER_PAGES - 1) < KEY_SLOTS);
const _: () = assert!(COMPILED_COSIGN_KEYS.len() <= MAX_COSIGN_KEYS);
/// Review m8 (b): the release build (feature `release`, which the reproducible build turns on)
/// can't compile with an empty compiled key set: every relayer key would be unapproved and the
/// relayer role would have no co-signer, so every 24/7 fire fails closed. The freeze census fills
/// both (mainnet keys in the mainnet build; the testnet build's own keys in the testnet build).
#[cfg(feature = "release")]
const _: () = assert!(
    !COMPILED_RELAYER_KEYS.is_empty() && !COMPILED_COSIGN_KEYS.is_empty(),
    "release build: fill COMPILED_RELAYER_KEYS and COMPILED_COSIGN_KEYS from the freeze census"
);
pub const COSIGN_K_DEFAULT: u128 = 1;
pub const COSIGN_K_MAX: u128 = MAX_COSIGN_KEYS as u128;
/// `max_age` in blocks: default 20 (plan §3.5 `cosign`), compiled bounds [5, 300].
pub const COSIGN_MAX_AGE_DEFAULT: u128 = 20;
pub const COSIGN_MAX_AGE_MIN: u128 = 5;
pub const COSIGN_MAX_AGE_MAX: u128 = 300;
pub const ROLE_RELAYER: &str = "relayer";

// ---------------------------------------------------------------- fee

pub const MAX_FEE_KEYS: usize = 4;

// ---------------------------------------------------------------- atoms

/// A setting's identity (plan §3.3: a veto is by item identity, section + id or key). `field`
/// splits a section's settings (the limit index, the feature bit, the tax view kind, ...).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemKey {
    pub section: u8,
    pub field: u8,
    pub key: String,
}

impl ItemKey {
    pub fn new(section: u8, field: u8, key: &str) -> Self {
        ItemKey { section, field, key: key.to_string() }
    }
}

pub const FEE_BPS: u8 = 0;
pub const FEE_RECIPIENT: u8 = 1;
pub const FEE_KEY: u8 = 2;
pub const COSIGN_KEY: u8 = 0;
pub const COSIGN_K: u8 = 1;
pub const COSIGN_MAX_AGE: u8 = 2;
/// C70-26: the relayer role's co-signing switch (`cosign.relayer.on`), the platform's only one: `Flag`, absent =
/// off. On narrows (at once, while the effective set holds at least k keys: `machine::run`), off widens.
pub const COSIGN_ON: u8 = 3;
/// A relayer addition as published (approved while listed). The append-only memory of every
/// addition the account ever applied is a bit set over the key slots in `pc`'s fixed part
/// (`Pc::relayer_was`, review m5), so "from = was listed" still holds after one is removed.
pub const RELAYER_ADD: u8 = 0;

/// One atom's value.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Val {
    Flag(bool),
    Num(u128),
    Text(String),
    /// A listed key with its platform index (None = not listed).
    Key(Option<u8>),
    /// A taxed template with its view gas (None = not in the list).
    Taxed(Option<u8>),
    Venue(Option<Box<VenueSpec>>),
    /// v1.7 (WP5 5e review M2): a removed overlay entry's recovery-only row (`GoneVenue`). Only the
    /// sync writes it, never a parse (appended: the earlier variants keep their borsh index).
    Gone(Box<GoneVenue>),
    /// v1.7 (W2c, ta-170-wp5b-layout.md §12): an entry of the venue generation in flight (`Vt::from`) that no landed
    /// page of the current one has moved yet: live in that older space (its table index `Vt::index`, its overrides and
    /// flags at slot `OLD_SLOT0 + idx`), its `idx` that generation's. Never stored as such (its row stays the entry it
    /// was written as) and never a parse; only a landing (moving it) or the completion (its recovery row) changes it.
    Old(Box<VenueSpec>),
}

/// The account facts the defaults depend on.
#[derive(Clone, Copy)]
pub struct Facts<'a> {
    pub base: &'a [Dex],
    pub creation_fee: u16,
    pub creation_recipient: &'a AccountId,
}

impl Facts<'_> {
    pub fn base_index(&self, id: &str) -> Option<usize> {
        self.base.iter().position(|d| d.id.as_str() == id).filter(|i| *i < BASE_SLOTS)
    }
}

pub fn compiled_key_index(list: &[&str], key: &str) -> Option<u8> {
    list.iter().position(|k| *k == key).map(|i| i as u8)
}

/// The compiled default of an atom: what an absent record or section means.
pub fn default_val(k: &ItemKey, f: &Facts) -> Val {
    match k.section {
        S_VENUES => {
            Val::Venue(f.base_index(&k.key).map(|i| Box::new(VenueSpec::default_for(f.base[i].kind, None))))
        }
        S_TAXED => Val::Taxed(compiled_taxed(&k.key, k.field).then_some(DEFAULT_TAX_VIEW_GAS)),
        S_LIMITS => Val::Num(LIMITS.get(k.field as usize).map(|l| l.default).unwrap_or(0)),
        S_FEATURES => Val::Flag(true),
        S_FEE => match k.field {
            FEE_BPS => Val::Num(f.creation_fee as u128),
            FEE_RECIPIENT => Val::Text(f.creation_recipient.to_string()),
            _ => Val::Flag(false),
        },
        S_RELAYER => Val::Key(compiled_key_index(&COMPILED_RELAYER_KEYS, &k.key)),
        S_COSIGN => match k.field {
            COSIGN_KEY => Val::Key(compiled_key_index(&COMPILED_COSIGN_KEYS, &k.key)),
            COSIGN_K => Val::Num(COSIGN_K_DEFAULT),
            COSIGN_ON => Val::Flag(false),
            _ => Val::Num(COSIGN_MAX_AGE_DEFAULT),
        },
        _ => Val::Flag(false),
    }
}

/// How a change from the applied value to the published one is classified (plan §3.1).
#[derive(Clone, Debug, PartialEq)]
pub enum Dir {
    Same,
    Narrow,
    Widen,
    /// Mixed: the narrowing part (this value) applies now, the published value waits (S18).
    Split(Val),
    Refuse(&'static str),
}

fn num_dir(o: u128, n: u128, lower_narrows: bool) -> Dir {
    match (o == n, (n < o) == lower_narrows) {
        (true, _) => Dir::Same,
        (false, true) => Dir::Narrow,
        (false, false) => Dir::Widen,
    }
}

fn key_dir(o: &Option<u8>, n: &Option<u8>) -> Dir {
    match (o, n) {
        (a, b) if a == b => Dir::Same,
        (None, Some(_)) => Dir::Widen,
        (Some(_), None) => Dir::Narrow,
        // the platform index is append-only: a key never moves (plan §3.3)
        _ => Dir::Refuse("reindexed"),
    }
}

/// Field by field (plan §3.4 table): identity changes are remove + add; programs added widen;
/// flags false -> true widen; `max_gas_tgas` and the top-ups raised widen; `leg2_min_gas_tgas`
/// lowered widens.
pub fn venue_dir(o: &Option<Box<VenueSpec>>, n: &Option<Box<VenueSpec>>) -> Dir {
    let (o, n) = match (o, n) {
        (None, None) => return Dir::Same,
        (None, Some(_)) => return Dir::Widen,
        (Some(_), None) => return Dir::Narrow,
        (Some(o), Some(n)) => (o, n),
    };
    // programs are a set: compare in one order, so a reorder is neither direction (nit)
    let sorted = |s: &VenueSpec| {
        let mut s = s.clone();
        s.programs.sort();
        s
    };
    let (o, n) = (&Box::new(sorted(o)), &Box::new(sorted(n)));
    if o == n {
        return Dir::Same;
    }
    if !o.same_identity(n) {
        return Dir::Split(Val::Venue(None));
    }
    let mut now = (**o).clone();
    now.programs = o.programs.iter().filter(|p| n.programs.contains(p)).cloned().collect();
    now.orderable &= n.orderable;
    now.chain_leg &= n.chain_leg;
    now.relayer &= n.relayer;
    now.enabled &= n.enabled;
    now.max_gas_tgas = o.max_gas_tgas.min(n.max_gas_tgas);
    now.leg2_min_gas_tgas = o.leg2_min_gas_tgas.max(n.leg2_min_gas_tgas);
    now.storage_top_up_op = U128(o.storage_top_up_op.0.min(n.storage_top_up_op.0));
    if now == **n {
        Dir::Narrow
    } else if now == **o {
        Dir::Widen
    } else {
        Dir::Split(Val::Venue(Some(Box::new(now))))
    }
}

pub fn direction(k: &ItemKey, o: &Val, n: &Val) -> Dir {
    if o == n {
        return Dir::Same;
    }
    match (k.section, o, n) {
        (S_VENUES, Val::Venue(o), Val::Venue(n)) => venue_dir(o, n),
        // 5e review M2: a recovery row stays while the entry is absent; listing it again (the same
        // id, at its own index or a new one) widens as a new entry does
        (S_VENUES, Val::Gone(_), Val::Venue(None)) => Dir::Same,
        (S_VENUES, Val::Gone(_), Val::Venue(Some(_))) => Dir::Widen,
        // a template added narrows; removed or its view gas changed either way widens (a tax view
        // that runs out of gas reads 0%, so lowering it fails open: second-pass M-E)
        (S_TAXED, Val::Taxed(None), Val::Taxed(Some(_))) => Dir::Narrow,
        (S_TAXED, Val::Taxed(_), Val::Taxed(_)) => Dir::Widen,
        (S_LIMITS, Val::Num(o), Val::Num(n)) => num_dir(*o, *n, true),
        (S_FEATURES, Val::Flag(o), Val::Flag(n)) => num_dir(*o as u128, *n as u128, true),
        (S_FEE, Val::Num(o), Val::Num(n)) => num_dir(*o, *n, true),
        (S_FEE, Val::Text(_), Val::Text(_)) => Dir::Widen,
        (S_FEE, Val::Flag(o), Val::Flag(n)) => num_dir(*o as u128, *n as u128, true),
        (S_RELAYER, Val::Key(o), Val::Key(n)) => key_dir(o, n),
        (S_COSIGN, Val::Key(o), Val::Key(n)) => key_dir(o, n),
        // k raised narrows; max_age lowered narrows
        (S_COSIGN, Val::Num(o), Val::Num(n)) => num_dir(*o, *n, k.field != COSIGN_K),
        // C70-26: co-signing on narrows, off widens
        (S_COSIGN, Val::Flag(o), Val::Flag(n)) => num_dir(*o as u128, *n as u128, false),
        _ => Dir::Refuse("invalid"),
    }
}

/// How long a widening atom waits: only a fee raise reaches the pending path (30 days); every other widening applies
/// at once (T2).
pub fn widen_delay(_k: &ItemKey) -> u64 {
    FEE_RAISE_DELAY_NS
}

/// The name an atom has in events and views.
pub fn item_name(k: &ItemKey) -> String {
    let s = SECTIONS.get(k.section as usize).copied().unwrap_or("?");
    match k.section {
        S_TAXED => format!("{s}:{}:{}", k.key, tax_kind_name(k.field)),
        S_LIMITS => format!("{s}:{}", LIMITS.get(k.field as usize).map(|l| l.name).unwrap_or("?")),
        S_FEATURES => format!("{s}:{}", FEATURES.get(k.field as usize).copied().unwrap_or("?")),
        S_FEE => match k.field {
            FEE_BPS => format!("{s}:fee_bps"),
            FEE_RECIPIENT => format!("{s}:recipient"),
            _ => format!("{s}:key:{}", k.key),
        },
        S_COSIGN => match k.field {
            COSIGN_KEY => format!("{s}:relayer:{}", k.key),
            COSIGN_K => format!("{s}:relayer:k"),
            COSIGN_ON => format!("{s}:relayer:on"),
            _ => format!("{s}:max_age"),
        },
        _ => format!("{s}:{}", k.key),
    }
}

// ---------------------------------------------------------------- 1Click and home slots

pub const MAX_ONECLICK_KEYS: usize = 3;
/// Plan §3.5 `oneclick` bounds.
pub const ONECLICK_SLIPPAGE_MIN: u16 = 50;
pub const ONECLICK_SLIPPAGE_MAX: u16 = 300;
pub const ONECLICK_LOSS_MIN: u16 = 30;
pub const ONECLICK_LOSS_MAX: u16 = 300;
/// The platform slot's compiled bounds (plan §3.5 defaults): slippage stays 1.6.1's 100 bps; Q20
/// (plan §2 Q20, R12) raises the default LOSS limit of a cross-chain withdraw to 150 bps (1.6.1:
/// 50). `intents::default_oneclick` (the 1.6.1 lane's) keeps its own values.
pub const ONECLICK_DEFAULT_SLIPPAGE_BPS: u16 = 100;
pub const ONECLICK_DEFAULT_LOSS_BPS: u16 = 150;
/// The factory's append-only 1Click key index gives the compiled manager key index 0.
pub const ONECLICK_DEFAULT_KEY_IDX: u8 = 0;

/// `pc`'s fixed `oneclick` slot (plan §3.3 `px` row): <= 3 keys with their 1Click key index, the
/// two bounds and a 256-bit tombstone set over the factory's append-only 1Click key index.
/// Stage B (F3): low 3 bits of `n` (`n & 0x07`) hold the count `0..=3` (100% Borsh-compatible with
/// existing `0, 1, 2, 3` records); bits `4..=6` (`(n >> 4) & 0x07`) hold a 3-bit PQ mask where bit
/// `i == 1` marks `keys[i].1` as an `ml-dsa-65-hash:` SHA3-256 handle (`0` = `ed25519:`).
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OneClickSlot {
    pub n: u8,
    pub keys: [(u8, [u8; 32]); MAX_ONECLICK_KEYS],
    pub max_slippage_bps: u16,
    pub max_loss_bps: u16,
    pub tombstones: [u8; 32],
    /// The highest 1Click `restricted_at_seq` applied to the owner's own `1c` (sixth pass m4,
    /// seventh pass m3): a restriction edits `1c` only if its seq is above it. Kept in this fixed
    /// slot so a restriction-only sync updates it in place.
    pub own_seq: u64,
}

const ONECLICK_COUNT_MASK: u8 = 0x07;
const ONECLICK_PQ_SHIFT: u8 = 4;

pub fn ed25519_bytes(k: &str) -> Option<[u8; 32]> {
    let b = near_sdk::bs58::decode(k.strip_prefix("ed25519:")?).into_vec().ok()?;
    b.try_into().ok()
}

pub fn ed25519_str(b: &[u8; 32]) -> String {
    format!("ed25519:{}", near_sdk::bs58::encode(b).into_string())
}

/// Parses an `ed25519:<bs58(32)>` (`pq = false`) or `ml-dsa-65-hash:<bs58(32)>` (`pq = true`) key.
pub fn parse_oneclick_key(k: &str) -> Option<([u8; 32], bool)> {
    if let Some(b) = ed25519_bytes(k) {
        Some((b, false))
    } else {
        owner_auth::parse_ml_dsa_65_hash(k).map(|h| (h, true))
    }
}

pub fn format_oneclick_key(bytes: &[u8; 32], pq: bool) -> String {
    if pq { owner_auth::ml_dsa_65_hash_str(bytes) } else { ed25519_str(bytes) }
}

/// Canonical cosign / 1Click key string: `ed25519:<bs58(32)>` or `ml-dsa-65-hash:<bs58(32)>` (Stage B).
pub fn cosign_key_canon(k: &str) -> Option<String> {
    parse_oneclick_key(k).map(|(b, pq)| format_oneclick_key(&b, pq))
}

impl OneClickSlot {
    pub fn compiled() -> Self {
        let mut s = OneClickSlot {
            n: 0,
            keys: [(0, [0; 32]); MAX_ONECLICK_KEYS],
            max_slippage_bps: ONECLICK_DEFAULT_SLIPPAGE_BPS,
            max_loss_bps: ONECLICK_DEFAULT_LOSS_BPS,
            tombstones: [0; 32],
            own_seq: 0,
        };
        if let Some(k) = ed25519_bytes(crate::intents::ONECLICK_MANAGER_KEY) {
            s.push_key(ONECLICK_DEFAULT_KEY_IDX, k, false);
        }
        s
    }

    pub fn count(&self) -> usize {
        ((self.n & ONECLICK_COUNT_MASK) as usize).min(MAX_ONECLICK_KEYS)
    }

    pub fn is_pq(&self, i: usize) -> bool {
        i < MAX_ONECLICK_KEYS && ((self.n >> (ONECLICK_PQ_SHIFT + i as u8)) & 1) != 0
    }

    pub fn key_str(&self, i: usize) -> String {
        format_oneclick_key(&self.keys[i].1, self.is_pq(i))
    }

    pub fn entries(&self) -> Vec<(u8, [u8; 32], bool)> {
        (0..self.count()).map(|i| (self.keys[i].0, self.keys[i].1, self.is_pq(i))).collect()
    }

    pub fn push_key(&mut self, idx: u8, k: [u8; 32], pq: bool) {
        let c = self.count();
        if c < MAX_ONECLICK_KEYS {
            self.keys[c] = (idx, k);
            let mut pq_bits = (self.n >> ONECLICK_PQ_SHIFT) & ONECLICK_COUNT_MASK;
            if pq {
                pq_bits |= 1 << (c as u8);
            } else {
                pq_bits &= !(1 << (c as u8));
            }
            self.n = ((c + 1) as u8) | (pq_bits << ONECLICK_PQ_SHIFT);
        }
    }

    pub fn set_entries(&mut self, keys: &[(u8, [u8; 32], bool)]) {
        self.n = 0;
        self.keys = [(0, [0; 32]); MAX_ONECLICK_KEYS];
        for (i, k, pq) in keys.iter().take(MAX_ONECLICK_KEYS) {
            self.push_key(*i, *k, *pq);
        }
    }

    pub fn set_keys(&mut self, keys: &[(u8, [u8; 32])]) {
        self.n = 0;
        self.keys = [(0, [0; 32]); MAX_ONECLICK_KEYS];
        for (i, k) in keys.iter().take(MAX_ONECLICK_KEYS) {
            self.push_key(*i, *k, false);
        }
    }

    pub fn tombstoned(&self, idx: u8) -> bool {
        self.tombstones[idx as usize / 8] & (1 << (idx % 8)) != 0
    }

    pub fn tombstone(&mut self, idx: u8) {
        self.tombstones[idx as usize / 8] |= 1 << (idx % 8);
    }

    /// The config every 1Click check would use from this slot (the verifier stays in code).
    pub fn config(&self) -> crate::intents::OneClickConfig {
        let mut c = crate::intents::default_oneclick();
        c.keys = (0..self.count()).map(|i| self.key_str(i)).collect();
        c.max_slippage_bps = self.max_slippage_bps;
        c.max_loss_bps = self.max_loss_bps;
        c
    }
}

pub const MAX_HOME: usize = 16;
pub const MAX_HOME_LEN: usize = 16;
/// X-14: the EVM home chains compiled in owner.rs (omft / omdep / HOT / 1cs forms).
pub const COMPILED_HOME: [&str; 9] = ["eth", "base", "arb", "gnosis", "bera", "pol", "bsc", "op", "avax"];

pub fn home_ok(c: &str) -> bool {
    (1..=MAX_HOME_LEN).contains(&c.len())
        && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// `pc`'s fixed `home` slot: <= 16 chain ids, zero padded.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeSlot {
    pub n: u8,
    pub chains: [[u8; MAX_HOME_LEN]; MAX_HOME],
}

impl HomeSlot {
    pub fn from_list(list: &[String]) -> Self {
        let mut s = HomeSlot { n: 0, chains: [[0; MAX_HOME_LEN]; MAX_HOME] };
        for c in list.iter().filter(|c| home_ok(c)).take(MAX_HOME) {
            s.chains[s.n as usize][..c.len()].copy_from_slice(c.as_bytes());
            s.n += 1;
        }
        s
    }

    pub fn compiled() -> Self {
        Self::from_list(&COMPILED_HOME.map(String::from))
    }

    pub fn list(&self) -> Vec<String> {
        self.chains[..(self.n as usize).min(MAX_HOME)]
            .iter()
            .map(|c| {
                String::from_utf8_lossy(&c[..c.iter().position(|b| *b == 0).unwrap_or(MAX_HOME_LEN)])
                    .into_owned()
            })
            .collect()
    }
}

// ---------------------------------------------------------------- fee records (F-03)

/// The signed bytes' domain tag (plan §3.5 "Per-account fee records").
pub const FEE_RECORD_TAG: &str = "nttrade-fee-record-v1";
pub const MAX_FEE_RECORDS: usize = 4;
pub const MAX_FEE_RECORD_NS: u64 = 180 * 24 * HOUR_NS;
/// Per fee key `fee_seq` memory (replay is never stopped by the owner-auth nonce store, M14).
pub const MAX_FEE_SEQS: usize = 8;

/// A fee record as signed by a key in `fee.fee_keys`.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeeRecord {
    pub account: AccountId,
    pub fee_bps: u16,
    pub until_ns: U64,
    pub fee_seq: U64,
}

/// The bytes a fee key signs: the domain tag, this account and the factory, then the record, so a
/// record can't be replayed on another account, network or purpose.
pub fn fee_record_bytes(r: &FeeRecord, factory: &AccountId) -> Vec<u8> {
    near_sdk::borsh::to_vec(&(FEE_RECORD_TAG, &r.account, factory, r.fee_bps, r.until_ns.0, r.fee_seq.0))
        .unwrap_or_default()
}

/// The account's live records `(fee_bps, until_ns)` and each fee key's last `fee_seq`.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeeRecords {
    pub live: Vec<(u16, u64)>,
    pub seqs: Vec<([u8; 32], u64)>,
}

impl FeeRecords {
    /// Applies a record whose signature by `key` is already verified (F-03): it only lowers this
    /// account's fee (`fee_bps` below `base`), ends within 180 days, carries a `fee_seq` above the
    /// key's last, and with 4 live replaces one only if it dominates it (fee <= and `until_ns` >=;
    /// fourth pass m9), else `E_FEE_RECORDS_FULL`. `listed` = the fee keys now in the config.
    pub fn insert(
        &mut self,
        r: &FeeRecord,
        me: &AccountId,
        key: [u8; 32],
        listed: &[[u8; 32]],
        base: u16,
        now: u64,
    ) -> Result<(), &'static str> {
        if &r.account != me {
            return Err("E_FEE_RECORD_ACCOUNT");
        }
        if !listed.contains(&key) {
            return Err("E_FEE_KEY");
        }
        if r.fee_bps >= base {
            return Err("E_FEE_RECORD_RAISE");
        }
        if r.until_ns.0 <= now || r.until_ns.0 > now.saturating_add(MAX_FEE_RECORD_NS) {
            return Err("E_FEE_RECORD_UNTIL");
        }
        let last = self.seqs.iter().find(|(k, _)| *k == key).map(|(_, s)| *s);
        if last.is_some_and(|s| r.fee_seq.0 <= s) {
            return Err("E_FEE_SEQ");
        }
        // computed on a copy, kept only on success: a refusal changes nothing (nit)
        let mut next = self.clone();
        next.live.retain(|(_, until)| *until > now);
        let rec = (r.fee_bps, r.until_ns.0);
        if next.live.len() >= MAX_FEE_RECORDS {
            let worst = next
                .live
                .iter()
                .enumerate()
                .filter(|(_, (fee, until))| rec.0 <= *fee && rec.1 >= *until)
                .max_by_key(|(_, (fee, _))| *fee)
                .map(|(i, _)| i)
                .ok_or("E_FEE_RECORDS_FULL")?;
            next.live[worst] = rec;
        } else {
            next.live.push(rec);
        }
        match next.seqs.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => e.1 = r.fee_seq.0,
            None => {
                if next.seqs.len() >= MAX_FEE_SEQS {
                    // keys no longer listed can't sign: their memory goes first
                    next.seqs.retain(|(k, _)| listed.contains(k));
                }
                if next.seqs.len() >= MAX_FEE_SEQS {
                    return Err("E_FEE_RECORDS_FULL");
                }
                next.seqs.push((key, r.fee_seq.0));
            }
        }
        *self = next;
        Ok(())
    }

    /// The minimum over `base` and every live record.
    pub fn effective(&self, base: u16, now: u64) -> u16 {
        self.live.iter().filter(|(_, until)| *until > now).map(|(fee, _)| *fee).fold(base, u16::min)
    }
}

#[cfg(test)]
mod m2_compiled_key_tests {
    use super::*;
    use crate::platform::dispatch::Dispatch;
    use crate::platform::effective::Effective;
    use crate::platform::records::{Pc, Po, Px, OVR_OWNER_ON};
    use crate::platform::roles::{empty_stored, listed_slot_with, seed_with, NO_SLOT, ROLE_RELAYER_ID};
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::{testing_env, NearToken, PublicKey};
    use owner_auth::testkit::PqSigner;

    fn validate_compiled_keys(relayers: &[&str], cosigners: &[&str]) -> Result<(), String> {
        if relayers.len() > COMPILED_KEY_SLOTS {
            return Err(format!("too many relayers: {}", relayers.len()));
        }
        let mut seen_r: Vec<&str> = Vec::with_capacity(relayers.len());
        for &k in relayers {
            let pk: PublicKey = k.parse().map_err(|_| format!("invalid relayer key: {k}"))?;
            if pk.curve_type() == near_sdk::CurveType::MLDSA65 {
                return Err(format!("MLDSA65 relayer key forbidden: {k}"));
            }
            if String::from(&pk) != k {
                return Err(format!("non-canonical relayer key: {k}"));
            }
            if seen_r.contains(&k) {
                return Err(format!("duplicate relayer key: {k}"));
            }
            seen_r.push(k);
        }
        if cosigners.len() > MAX_COSIGN_KEYS {
            return Err(format!("too many cosigners: {}", cosigners.len()));
        }
        let mut seen_c: Vec<&str> = Vec::with_capacity(cosigners.len());
        for &k in cosigners {
            let Some(canon) = cosign_key_canon(k) else {
                return Err(format!("invalid cosign key: {k}"));
            };
            if canon != k {
                return Err(format!("non-canonical cosign key: {k}"));
            }
            if seen_c.contains(&k) {
                return Err(format!("duplicate cosign key: {k}"));
            }
            seen_c.push(k);
        }
        Ok(())
    }

    #[test]
    fn compiled_keys_are_canonical_and_unique() {
        validate_compiled_keys(&COMPILED_RELAYER_KEYS, &COMPILED_COSIGN_KEYS)
            .expect("compiled relayer and cosign keys must be canonical and unique");

        // Prove validator catches duplicates, non-canonical keys, and MLDSA65 relayer keys
        let r0 = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
        let r1 = "ed25519:37a54155172711906963653732366334323564336634";
        let pq = PqSigner::random();
        let pq_handle = pq.handle_str();
        let pq_pk_str = format!("ml-dsa-65:{}", near_sdk::bs58::encode(pq.raw_pk()).into_string());

        assert!(validate_compiled_keys(&[r0], &[r0, pq_handle.as_str()]).is_ok());
        assert!(validate_compiled_keys(&[r0, r0], &[]).is_err(), "duplicate relayer");
        assert!(validate_compiled_keys(&[&pq_pk_str], &[]).is_err(), "MLDSA65 relayer forbidden");
        assert!(validate_compiled_keys(&["not-a-key"], &[]).is_err(), "invalid relayer");
        assert!(validate_compiled_keys(&[], &[r0, r0]).is_err(), "duplicate cosigner");
        assert!(validate_compiled_keys(&[], &[r1]).is_err(), "bad cosigner");
    }

    #[test]
    fn compiled_key_helpers_cover_hop_seed_relayer_set_and_cosign() {
        let r0 = "ed25519:6E8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
        let r1 = "ed25519:reYaWhvwu8Jzo3WUM3zhn6VrhuMEF4eADL17qtRVifc";
        let r_add = "ed25519:7A8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
        let r_unknown = "ed25519:8B8sCci9badyRkXb3JoRpBj5p8C6Tw41ELDZoiihKEtp";
        let pq = PqSigner::random();
        let pq_handle = pq.handle_str();

        let compiled_r = [r0, r1];
        let compiled_c = [r0, pq_handle.as_str()];
        validate_compiled_keys(&compiled_r, &compiled_c).unwrap();

        // 1. compiled_key_index & listed_slot_with (compiled slots 0..32 + applied addition at slot 32)
        assert_eq!(compiled_key_index(&compiled_r, r0), Some(0));
        assert_eq!(compiled_key_index(&compiled_r, r1), Some(1));
        assert_eq!(compiled_key_index(&compiled_r, r_add), None);
        let relayer_atoms = vec![(ItemKey::new(S_RELAYER, RELAYER_ADD, r_add), Val::Key(Some(32)))];
        assert_eq!(listed_slot_with(&relayer_atoms, &compiled_r, r0), Some(0));
        assert_eq!(listed_slot_with(&relayer_atoms, &compiled_r, r1), Some(1));
        assert_eq!(listed_slot_with(&relayer_atoms, &compiled_r, r_add), Some(32));
        assert_eq!(listed_slot_with(&relayer_atoms, &compiled_r, r_unknown), None);

        // 2. 1.6.0 -> 1.7.0 hop: existing relayer key in `ar` matches compiled set via roles::seed_with
        testing_env!(VMContextBuilder::new()
            .current_account_id("ta.factory.near".parse().unwrap())
            .account_balance(NearToken::from_near(5))
            .build());
        let pk_r1: PublicKey = r1.parse().unwrap();
        let pk_unk: PublicKey = r_unknown.parse().unwrap();
        let mut st_roles = empty_stored();
        let missing = seed_with(&mut st_roles, &[pk_r1.clone(), pk_unk.clone()], ONE_NEAR, &compiled_r);
        assert_eq!(missing, 0, "seed_with must succeed within budget");
        let rl = st_roles.rl();
        assert_eq!(rl.slot(ROLE_RELAYER_ID, &pk_r1), Some(1), "1.6.0 key in compiled set resolves to slot 1");
        assert_eq!(rl.slot(ROLE_RELAYER_ID, &pk_unk), None, "unknown key resolves to NO_SLOT");
        assert!(rl.roles[0].keys.iter().any(|e| e.key == pk_unk && e.slot == NO_SLOT));

        // 3. Effective::relayer_slot_was_listed_with & Dispatch::relayer_set_with (refusal + owner override)
        let mut pc = Pc::compiled(30);
        pc.atoms.push((ItemKey::new(S_RELAYER, RELAYER_ADD, r_add), Val::Key(Some(32))));
        pc.mark_relayer_was(32);
        let mut px = Px::empty(0);
        px.refuse_key(0); // refuse compiled slot 0
        let mut po = Po::default();
        let old_state = crate::platform::load();
        let mut new_state = old_state.clone();
        new_state.pc = Some(pc.clone());
        new_state.px = Some(px.clone());
        new_state.po = Some(po.clone());
        crate::platform::save(&old_state, &new_state);

        let eff = Effective::new(&new_state, 30);
        assert!(eff.relayer_slot_was_listed_with(0, compiled_r.len()));
        assert!(eff.relayer_slot_was_listed_with(1, compiled_r.len()));
        assert!(!eff.relayer_slot_was_listed_with(2, compiled_r.len()));
        assert!(eff.relayer_slot_was_listed_with(32, compiled_r.len()));

        let fees: AccountId = "fees.near".parse().unwrap();
        let disp = Dispatch::load(&[], 30, &fees, 1_000);
        assert_eq!(
            disp.relayer_set_with(&compiled_r),
            vec![(1, r1.to_string()), (32, r_add.to_string())],
            "refused compiled slot 0 excluded, slot 1 + added slot 32 kept"
        );
        // Owner override re-enables refused compiled slot 0
        po.set_relayer(0, OVR_OWNER_ON);
        let mut new_state2 = new_state.clone();
        new_state2.po = Some(po);
        crate::platform::save(&new_state, &new_state2);
        let disp2 = Dispatch::load(&[], 30, &fees, 1_000);
        assert_eq!(
            disp2.relayer_set_with(&compiled_r),
            vec![(0, r0.to_string()), (1, r1.to_string()), (32, r_add.to_string())]
        );

        // 4. Effective::cosign_with (compiled ed25519 + ml-dsa-65-hash, added slot, removal atom, px bit off)
        let facts = Facts { base: &[], creation_fee: 30, creation_recipient: &fees };
        let mut pc_c = Pc::compiled(30);
        pc_c.atoms.push((ItemKey::new(S_COSIGN, COSIGN_KEY, r_add), Val::Key(Some(2))));
        let mut px_c = Px::empty(0);
        let mut st_c = old_state.clone();
        st_c.pc = Some(pc_c.clone());
        st_c.px = Some(px_c.clone());
        let eff_c = Effective::new(&st_c, 30);
        let (keys, _, _) = eff_c.cosign_with(&facts, &compiled_c);
        assert_eq!(
            keys,
            vec![(0, r0.to_string()), (1, pq_handle.clone()), (2, r_add.to_string())]
        );
        // Disable compiled PQ slot 1 via px.cosign_keys_off bit 1
        px_c.cosign_keys_off |= 1 << 1;
        st_c.px = Some(px_c.clone());
        let eff_c2 = Effective::new(&st_c, 30);
        let (keys2, _, _) = eff_c2.cosign_with(&facts, &compiled_c);
        assert_eq!(keys2, vec![(0, r0.to_string()), (2, r_add.to_string())]);
        // Remove compiled slot 0 via pc atom Val::Key(None)
        pc_c.atoms.push((ItemKey::new(S_COSIGN, COSIGN_KEY, r0), Val::Key(None)));
        st_c.pc = Some(pc_c);
        let eff_c3 = Effective::new(&st_c, 30);
        let (keys3, _, _) = eff_c3.cosign_with(&facts, &compiled_c);
        assert_eq!(keys3, vec![(2, r_add.to_string())]);
    }
}
