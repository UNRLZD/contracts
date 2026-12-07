//! v1.6 universal owner (docs/owner-v16-spec.md §2–§5, API §6.1): the signed door
//! (`owner_signed`), owner kind + auth keys + salt (`ow`), used nonces (`un`), home withdraws for
//! signer-kind owners, and the cross-chain home destination. The owner action bodies are the ones
//! the predecessor `owner_*` methods run (lib.rs, "owner action bodies").
use crate::*;
use owner_auth::{
    self as oa, Home, MultiPayload, NonceStore, OwnerAuthInit, OwnerKind, PublicKey as AuthKey,
};

pub const K_OWNER_AUTH: &[u8] = b"ow";
pub const K_OWNER_NONCES: &[u8] = b"un";
/// v1.7 (C70-16, M5): the used-nonce floor, borsh u64: the highest nonce deadline the full `un`
/// store evicted (owner-auth `NonceStore`). Absent = 0: nothing evicted yet (every 1.6.0 account).
pub const K_NONCE_FLOOR: &[u8] = b"uf";
/// v1.7 (WP4, A-14 / UNR-C-11): the auth keys that signed an accepted payload (proof by use), borsh
/// `Vec<PublicKey>`; only these count as usable for `E_LAST_KEY` (raw key reserved by WP9).
pub const K_PROVEN: &[u8] = b"pa";
/// v1.7 Stage B: opt-in hybrid PQ policy flag (`[1]` when enabled, removed when off; 43 B total,
/// kept during close alongside `ow`/`pa`, fitting within `SIGNED_STATE_BYTES = 2_048`).
pub const K_PQ_POLICY: &[u8] = b"qp";
/// v1.7 (WP4, X-05): `owner_call`'s bounds (docs/money-flows/owner-call.md rule 3).
pub const MAX_CALL_METHOD: usize = 256;
pub const MAX_CALL_ARGS: usize = 2_048;
/// What `owner_call` keeps for itself after the check: the call's action, the event, the return.
const OWNER_CALL_OVERHEAD: u64 = 5 * TGAS;
/// `withdraw_cross_chain(dest_id = HOME_DEST)`: the destination is derived from the owner (§5.2).
pub const HOME_DEST: u32 = u32::MAX;
/// Signed `upgrade`: the factory's `get_approved_code_hashes` read, then `on_upgrade_checked`.
const GAS_FACTORY_VIEW: u64 = 5;
/// on_upgrade_checked: itself + UseGlobalContract + migrate (GAS_MIGRATE) + the guard call.
const GAS_UPGRADE_CB: u64 = 60;

/// The owner's signing setup (spec §4.1), borsh under `ow`.
#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq)]
pub struct OwnerAuth {
    pub kind: OwnerKind,
    pub home: Home,
    pub signed_enabled: bool,
    /// the key the owner id is derived from may sign (off = "my original key leaked")
    pub implicit_enabled: bool,
    pub auth_keys: Vec<AuthKey>,
    pub salt: [u8; 4],
    /// Home = the owner's intents.near balance. Only for owners created through the signed path
    /// (factory 1.3.0 `owner_auth`). NEAR-wallet owners (named, and 64-hex / 0x accounts created
    /// or migrated by the id rule) keep 1.5's native withdraw to the owner account (owner rule:
    /// no existing user's experience gets worse).
    pub intents_home: bool,
}

/// The stored record; absent (code 1.6 without `migrate`, never in practice) = the id rule with
/// signatures off.
pub fn owner_auth(owner: &AccountId) -> OwnerAuth {
    env::storage_read(K_OWNER_AUTH)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or(OwnerAuth {
            kind: OwnerKind::from_id(owner.as_str()),
            home: Home::Near,
            signed_enabled: false,
            implicit_enabled: true,
            auth_keys: vec![],
            salt: [0; 4],
            intents_home: false,
        })
}

fn save_owner_auth(a: &OwnerAuth) {
    env::storage_write(K_OWNER_AUTH, &near_sdk::borsh::to_vec(a).unwrap_or_else(|_| fail("E_STATE")));
}

pub fn hybrid_auth() -> bool {
    env::storage_read(K_PQ_POLICY).is_some_and(|b| b == [1])
}

fn save_hybrid_auth(enabled: bool) {
    if enabled {
        env::storage_write(K_PQ_POLICY, &[1]);
    } else {
        env::storage_remove(K_PQ_POLICY);
    }
}

fn has_active_classical(a: &OwnerAuth, p: &[AuthKey], implicit_in_call: bool) -> bool {
    (implicit_in_call && a.implicit_enabled && a.kind.is_signer())
        || a.auth_keys.iter().any(|k| !k.is_post_quantum() && p.contains(k))
}

fn has_proven_pq(a: &OwnerAuth, p: &[AuthKey]) -> bool {
    a.auth_keys.iter().any(|k| k.is_post_quantum() && p.contains(k))
}

/// sha256(random_seed ‖ previous salt)[..4], never equal to the previous salt (a rotation always
/// voids every payload signed under the old one).
fn random_salt(prev: [u8; 4]) -> [u8; 4] {
    let h = env::sha256_array([env::random_seed_array().as_slice(), &prev].concat());
    let mut s = [h[0], h[1], h[2], h[3]];
    if s == prev {
        s[0] ^= 1;
    }
    s
}

/// `init` / `migrate` (spec §3): a verified creation (factory 1.3.0 passes `init`) has signatures
/// on and its kind must fit the id; otherwise the id rule, with signatures on only for `0x`
/// (Secp256k1: an eth-implicit key cannot rotate).
pub(crate) fn write_initial_owner_auth(owner: &AccountId, init: Option<OwnerAuthInit>) {
    let by_id = OwnerKind::from_id(owner.as_str());
    let a = match init {
        Some(i) => {
            let fits = match i.kind {
                OwnerKind::Named => false,
                OwnerKind::Ed25519 => by_id == OwnerKind::Ed25519,
                OwnerKind::Secp256k1 | OwnerKind::P256 => by_id == OwnerKind::Secp256k1,
            };
            if !fits || (i.home == Home::Solana && i.kind != OwnerKind::Ed25519) {
                fail("E_OWNER_KIND");
            }
            OwnerAuth {
                kind: i.kind,
                home: i.home,
                signed_enabled: true,
                implicit_enabled: true,
                auth_keys: vec![],
                salt: random_salt([0; 4]),
                intents_home: true,
            }
        }
        None => OwnerAuth {
            kind: by_id,
            home: Home::Near,
            signed_enabled: by_id == OwnerKind::Secp256k1,
            implicit_enabled: true,
            auth_keys: vec![],
            salt: random_salt([0; 4]),
            intents_home: false,
        },
    };
    save_owner_auth(&a);
}

fn nonces() -> NonceStore {
    env::storage_read(K_OWNER_NONCES)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or_default()
}

fn nonce_floor() -> u64 {
    env::storage_read(K_NONCE_FLOOR)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or(0)
}

/// One owner op (spec §2.4). Arguments are those of the matching `owner_*` method.
#[derive(Clone, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[cfg_attr(
    test,
    serde(crate = "near_sdk::serde", tag = "op", rename_all = "snake_case", deny_unknown_fields)
)]
pub enum OwnerOp {
    AddKey {
        public_key: PublicKey,
    },
    RemoveKey {
        public_key: PublicKey,
    },
    /// v1.7 (WP6s, C70-87): `owner_switch_keys`; stands alone (CTO 27 Nov 19:15Z: its gas never shares a payload, and
    /// one switch per payload, so E_DUP_KEY sees every key of it).
    SwitchKeys {
        add: Vec<PublicKey>,
        remove: Vec<PublicKey>,
    },
    Withdraw {
        token: Option<AccountId>,
        amount: U128,
        to: AccountId,
    },
    WithdrawAll {
        to: AccountId,
        tokens: Vec<AccountId>,
    },
    WithdrawHome {
        token: Option<AccountId>,
        amount: U128,
    },
    SetCaps {
        caps: Caps,
    },
    SetAutomationKey {
        public_key: PublicKey,
        allowance: U128,
        /// v1.7 (WP10): a NEP-611 gas key with `lanes` nonce lanes
        #[cfg_attr(test, serde(default))]
        gas_key: Option<bool>,
        #[cfg_attr(test, serde(default))]
        lanes: Option<u32>,
    },
    /// (unit ops are empty structs, so `deny_unknown_fields` applies to them too)
    /// 1.6.0's meaning and shape (v1.7, C70-81): the slot vacated, its keys deleted.
    RevokeAutomation {},
    /// v1.7 (C70-81, plan D10): pauses the automation slot, the keys kept.
    PauseAutomation {},
    /// v1.7 (WP10): lifts any pause of the automation slot.
    ResumeAutomation {},
    ClearRelayerKey {
        public_key: PublicKey,
    },
    SetRelayerAllowance {
        weekly_yocto: U128,
    },
    ReclaimDexStorage {
        dex: AccountId,
    },
    AddWithdrawDestination {
        label: String,
        asset: String,
        recipient: String,
        recipient_type: String,
    },
    RemoveWithdrawDestination {
        dest_id: u32,
    },
    SetOneclickConfig {
        keys: Vec<String>,
        max_slippage_bps: u16,
        intents: Option<AccountId>,
        max_loss_bps: Option<u16>,
    },
    /// v1.7 (T10, T13)
    SetRouteTerms {
        #[cfg_attr(test, serde(default))]
        quote_age_s: Option<u32>,
        #[cfg_attr(test, serde(default))]
        cont_max_s: Option<u32>,
    },
    SetWithdrawCap {
        daily_cap_yocto: Option<U128>,
        daily_cap_usd: Option<U128>,
    },
    WithdrawFromIntents {
        token: AccountId,
        amount: U128,
        /// v1.7 (A-03): close the routes that reserve `token` first
        #[cfg_attr(test, serde(default))]
        force: Option<bool>,
    },
    WithdrawViaIntents {
        token: AccountId,
        amount: U128,
        deposit_address: String,
    },
    Upgrade {
        code_hash: Base58CryptoHash,
    },
    AddAuthKey {
        public_key: AuthKey,
    },
    RemoveAuthKey {
        public_key: AuthKey,
    },
    SetImplicitKey {
        enabled: bool,
    },
    /// v1.7 Stage B: opt-in hybrid PQ requirement (classical AND ML-DSA-65).
    SetHybridAuth {
        enabled: bool,
    },
    RotateSalt {},
    /// F-01
    SetAutoUpgrade {
        enabled: bool,
    },
    CancelAutoUpgrade {},
    /// F-19
    Rescue {
        asset: crate::upgrade::RescueAsset,
    },
    /// C70-58: `owner_release_lock`.
    ReleaseLock {
        token: AccountId,
    },
    /// v1.7 (plan §3.3 `oa`): NOT an op. The carried consent rides next to the ops in a signed
    /// payload's `ops` as `{"op": "accept", section, hash, clear_oneclick?}` (one element, so it
    /// costs no second deserializer: an untagged form added 15 KB of wasm). `check_signed` takes it
    /// out before the op rules: it never counts, so `Upgrade` and `WithdrawAll` still stand alone;
    /// at most one; never alone. It is stored before the ops run.
    Accept {
        section: String,
        hash: Base58CryptoHash,
        #[cfg_attr(test, serde(default))]
        clear_oneclick: bool,
    },
    /// v1.7 (plan §3.3, WP5 5c): the platform-config controls (platform/controls.rs).
    AcceptConfig {
        section: String,
        hash: Base58CryptoHash,
        #[cfg_attr(test, serde(default))]
        clear_oneclick: bool,
    },
    VetoConfig {
        items: Option<Vec<String>>,
        all: Option<bool>,
    },
    LiftVeto {
        items: Option<Vec<String>>,
        all: Option<bool>,
    },
    SetFollow {
        on: bool,
    },
    /// `seq`: required with `Enabled` / `allow: true` (the seq the owner's screen read; review M1).
    VenueOverride {
        id: AccountId,
        state: crate::platform::controls::OverrideState,
        #[cfg_attr(test, serde(default))]
        seq: Option<U64>,
    },
    FeatureOverride {
        bit: u8,
        state: crate::platform::controls::OverrideState,
        #[cfg_attr(test, serde(default))]
        seq: Option<U64>,
    },
    RelayerOverride {
        public_key: PublicKey,
        allow: bool,
        #[cfg_attr(test, serde(default))]
        seq: Option<U64>,
    },
    /// B-04
    ClearOneclickConfig {},
    /// v1.7 (WP4, X-05 / Q11): the owner escape call (docs/money-flows/owner-call.md); `gas` in
    /// gas units, `args` JSON text.
    Call {
        receiver: AccountId,
        method: String,
        args: String,
        deposit: U128,
        gas: U64,
    },
    /// v1.7 (C70-40): `owner_approve_builder` (`max_fee` in tenths of a basis point; 0 revokes).
    ApproveBuilder {
        builder: AccountId,
        max_fee: u32,
    },
    /// UNR-D-22: `owner_release_stake` (recover orphaned route/order storage stake).
    ReleaseStake {
        id: String,
    },
    /// C70-50 (`owner_close_account`): drain, tear down state, refund factory, leave shell or delete.
    Close {
        #[cfg_attr(test, serde(default))]
        beneficiary: Option<AccountId>,
        #[cfg_attr(test, serde(default))]
        assets: Option<Vec<crate::close::CloseAsset>>,
        #[cfg_attr(test, serde(default))]
        keys: Option<Vec<PublicKey>>,
        #[cfg_attr(test, serde(default))]
        abort: Option<bool>,
    },
}

/// Custom visitor eliminates `#[serde(tag = "op")]` buffering (`serde::__private::de::Content` + duplicate variant
/// struct deserializers).
impl<'de> near_sdk::serde::Deserialize<'de> for OwnerOp {
    fn deserialize<D: near_sdk::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use near_sdk::serde::de::{self, value::MapAccessDeserializer, MapAccess, Visitor};
        use near_sdk::serde::Deserialize;

        const VARIANTS: &[&str] = &[
            "add_key",
            "remove_key",
            "switch_keys",
            "withdraw",
            "withdraw_all",
            "withdraw_home",
            "set_caps",
            "set_automation_key",
            "revoke_automation",
            "pause_automation",
            "resume_automation",
            "clear_relayer_key",
            "set_relayer_allowance",
            "reclaim_dex_storage",
            "add_withdraw_destination",
            "remove_withdraw_destination",
            "set_oneclick_config",
            "set_route_terms",
            "set_withdraw_cap",
            "withdraw_from_intents",
            "withdraw_via_intents",
            "upgrade",
            "add_auth_key",
            "remove_auth_key",
            "set_implicit_key",
            "set_hybrid_auth",
            "rotate_salt",
            "set_auto_upgrade",
            "cancel_auto_upgrade",
            "rescue",
            "release_lock",
            "accept",
            "accept_config",
            "veto_config",
            "lift_veto",
            "set_follow",
            "venue_override",
            "feature_override",
            "relayer_override",
            "clear_oneclick_config",
            "call",
            "approve_builder",
            "release_stake",
            "close",
        ];

        #[derive(Clone, Copy)]
        enum Kind {
            AddKey,
            RemoveKey,
            SwitchKeys,
            Withdraw,
            WithdrawAll,
            WithdrawHome,
            SetCaps,
            SetAutomationKey,
            RevokeAutomation,
            PauseAutomation,
            ResumeAutomation,
            ClearRelayerKey,
            SetRelayerAllowance,
            ReclaimDexStorage,
            AddWithdrawDestination,
            RemoveWithdrawDestination,
            SetOneclickConfig,
            SetRouteTerms,
            SetWithdrawCap,
            WithdrawFromIntents,
            WithdrawViaIntents,
            Upgrade,
            AddAuthKey,
            RemoveAuthKey,
            SetImplicitKey,
            SetHybridAuth,
            RotateSalt,
            SetAutoUpgrade,
            CancelAutoUpgrade,
            Rescue,
            ReleaseLock,
            Accept,
            AcceptConfig,
            VetoConfig,
            LiftVeto,
            SetFollow,
            VenueOverride,
            FeatureOverride,
            RelayerOverride,
            ClearOneclickConfig,
            Call,
            ApproveBuilder,
            ReleaseStake,
            Close,
        }

        impl<'de> Deserialize<'de> for Kind {
            fn deserialize<D: near_sdk::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl Visitor<'_> for V {
                    type Value = Kind;
                    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                        f.write_str("OwnerOp tag")
                    }
                    fn visit_str<E: de::Error>(self, s: &str) -> Result<Kind, E> {
                        match s {
                            "add_key" => Ok(Kind::AddKey),
                            "remove_key" => Ok(Kind::RemoveKey),
                            "switch_keys" => Ok(Kind::SwitchKeys),
                            "withdraw" => Ok(Kind::Withdraw),
                            "withdraw_all" => Ok(Kind::WithdrawAll),
                            "withdraw_home" => Ok(Kind::WithdrawHome),
                            "set_caps" => Ok(Kind::SetCaps),
                            "set_automation_key" => Ok(Kind::SetAutomationKey),
                            "revoke_automation" => Ok(Kind::RevokeAutomation),
                            "pause_automation" => Ok(Kind::PauseAutomation),
                            "resume_automation" => Ok(Kind::ResumeAutomation),
                            "clear_relayer_key" => Ok(Kind::ClearRelayerKey),
                            "set_relayer_allowance" => Ok(Kind::SetRelayerAllowance),
                            "reclaim_dex_storage" => Ok(Kind::ReclaimDexStorage),
                            "add_withdraw_destination" => Ok(Kind::AddWithdrawDestination),
                            "remove_withdraw_destination" => Ok(Kind::RemoveWithdrawDestination),
                            "set_oneclick_config" => Ok(Kind::SetOneclickConfig),
                            "set_route_terms" => Ok(Kind::SetRouteTerms),
                            "set_withdraw_cap" => Ok(Kind::SetWithdrawCap),
                            "withdraw_from_intents" => Ok(Kind::WithdrawFromIntents),
                            "withdraw_via_intents" => Ok(Kind::WithdrawViaIntents),
                            "upgrade" => Ok(Kind::Upgrade),
                            "add_auth_key" => Ok(Kind::AddAuthKey),
                            "remove_auth_key" => Ok(Kind::RemoveAuthKey),
                            "set_implicit_key" => Ok(Kind::SetImplicitKey),
                            "set_hybrid_auth" => Ok(Kind::SetHybridAuth),
                            "rotate_salt" => Ok(Kind::RotateSalt),
                            "set_auto_upgrade" => Ok(Kind::SetAutoUpgrade),
                            "cancel_auto_upgrade" => Ok(Kind::CancelAutoUpgrade),
                            "rescue" => Ok(Kind::Rescue),
                            "release_lock" => Ok(Kind::ReleaseLock),
                            "accept" => Ok(Kind::Accept),
                            "accept_config" => Ok(Kind::AcceptConfig),
                            "veto_config" => Ok(Kind::VetoConfig),
                            "lift_veto" => Ok(Kind::LiftVeto),
                            "set_follow" => Ok(Kind::SetFollow),
                            "venue_override" => Ok(Kind::VenueOverride),
                            "feature_override" => Ok(Kind::FeatureOverride),
                            "relayer_override" => Ok(Kind::RelayerOverride),
                            "clear_oneclick_config" => Ok(Kind::ClearOneclickConfig),
                            "call" => Ok(Kind::Call),
                            "approve_builder" => Ok(Kind::ApproveBuilder),
                            "release_stake" => Ok(Kind::ReleaseStake),
                            "close" => Ok(Kind::Close),
                            _ => Err(de::Error::unknown_variant(s, VARIANTS)),
                        }
                    }
                }
                d.deserialize_str(V)
            }
        }

        #[repr(u8)]
        #[derive(Clone, Copy)]
        enum Field {
            Op = 0,
            PublicKey,
            Add,
            Remove,
            Token,
            Amount,
            To,
            Tokens,
            Caps,
            Allowance,
            GasKey,
            Lanes,
            WeeklyYocto,
            Dex,
            Label,
            Asset,
            Recipient,
            RecipientType,
            DestId,
            Keys,
            MaxSlippageBps,
            Intents,
            MaxLossBps,
            QuoteAgeS,
            ContMaxS,
            DailyCapYocto,
            DailyCapUsd,
            Force,
            DepositAddress,
            CodeHash,
            Enabled,
            Section,
            Hash,
            ClearOneclick,
            Items,
            All,
            On,
            Id,
            State,
            Seq,
            Bit,
            Allow,
            Receiver,
            Method,
            Args,
            Deposit,
            Gas,
            Builder,
            MaxFee,
            Beneficiary,
            Assets,
            Abort,
        }

        const FIELD_NAMES: [&str; 52] = [
            "op",
            "public_key",
            "add",
            "remove",
            "token",
            "amount",
            "to",
            "tokens",
            "caps",
            "allowance",
            "gas_key",
            "lanes",
            "weekly_yocto",
            "dex",
            "label",
            "asset",
            "recipient",
            "recipient_type",
            "dest_id",
            "keys",
            "max_slippage_bps",
            "intents",
            "max_loss_bps",
            "quote_age_s",
            "cont_max_s",
            "daily_cap_yocto",
            "daily_cap_usd",
            "force",
            "deposit_address",
            "code_hash",
            "enabled",
            "section",
            "hash",
            "clear_oneclick",
            "items",
            "all",
            "on",
            "id",
            "state",
            "seq",
            "bit",
            "allow",
            "receiver",
            "method",
            "args",
            "deposit",
            "gas",
            "builder",
            "max_fee",
            "beneficiary",
            "assets",
            "abort",
        ];

        const fn b(f: Field) -> u64 {
            1u64 << (f as u8)
        }

        impl<'de> Deserialize<'de> for Field {
            fn deserialize<D: near_sdk::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl Visitor<'_> for V {
                    type Value = Field;
                    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                        f.write_str("OwnerOp field")
                    }
                    fn visit_str<E: de::Error>(self, s: &str) -> Result<Field, E> {
                        match s {
                            "op" => Ok(Field::Op),
                            "public_key" => Ok(Field::PublicKey),
                            "add" => Ok(Field::Add),
                            "remove" => Ok(Field::Remove),
                            "token" => Ok(Field::Token),
                            "amount" => Ok(Field::Amount),
                            "to" => Ok(Field::To),
                            "tokens" => Ok(Field::Tokens),
                            "caps" => Ok(Field::Caps),
                            "allowance" => Ok(Field::Allowance),
                            "gas_key" => Ok(Field::GasKey),
                            "lanes" => Ok(Field::Lanes),
                            "weekly_yocto" => Ok(Field::WeeklyYocto),
                            "dex" => Ok(Field::Dex),
                            "label" => Ok(Field::Label),
                            "asset" => Ok(Field::Asset),
                            "recipient" => Ok(Field::Recipient),
                            "recipient_type" => Ok(Field::RecipientType),
                            "dest_id" => Ok(Field::DestId),
                            "keys" => Ok(Field::Keys),
                            "max_slippage_bps" => Ok(Field::MaxSlippageBps),
                            "intents" => Ok(Field::Intents),
                            "max_loss_bps" => Ok(Field::MaxLossBps),
                            "quote_age_s" => Ok(Field::QuoteAgeS),
                            "cont_max_s" => Ok(Field::ContMaxS),
                            "daily_cap_yocto" => Ok(Field::DailyCapYocto),
                            "daily_cap_usd" => Ok(Field::DailyCapUsd),
                            "force" => Ok(Field::Force),
                            "deposit_address" => Ok(Field::DepositAddress),
                            "code_hash" => Ok(Field::CodeHash),
                            "enabled" => Ok(Field::Enabled),
                            "section" => Ok(Field::Section),
                            "hash" => Ok(Field::Hash),
                            "clear_oneclick" => Ok(Field::ClearOneclick),
                            "items" => Ok(Field::Items),
                            "all" => Ok(Field::All),
                            "on" => Ok(Field::On),
                            "id" => Ok(Field::Id),
                            "state" => Ok(Field::State),
                            "seq" => Ok(Field::Seq),
                            "bit" => Ok(Field::Bit),
                            "allow" => Ok(Field::Allow),
                            "receiver" => Ok(Field::Receiver),
                            "method" => Ok(Field::Method),
                            "args" => Ok(Field::Args),
                            "deposit" => Ok(Field::Deposit),
                            "gas" => Ok(Field::Gas),
                            "builder" => Ok(Field::Builder),
                            "max_fee" => Ok(Field::MaxFee),
                            "beneficiary" => Ok(Field::Beneficiary),
                            "assets" => Ok(Field::Assets),
                            "abort" => Ok(Field::Abort),
                            _ => Err(de::Error::unknown_field(s, &[])),
                        }
                    }
                }
                d.deserialize_identifier(V)
            }
        }

        enum RawAsset {
            Str(String),
            Rescue(crate::upgrade::RescueAsset),
        }
        impl<'de> Deserialize<'de> for RawAsset {
            fn deserialize<D: near_sdk::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = RawAsset;
                    fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                        f.write_str("asset string or RescueAsset")
                    }
                    fn visit_str<E: de::Error>(self, s: &str) -> Result<RawAsset, E> {
                        Ok(RawAsset::Str(s.to_owned()))
                    }
                    fn visit_string<E: de::Error>(self, s: String) -> Result<RawAsset, E> {
                        Ok(RawAsset::Str(s))
                    }
                    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<RawAsset, A::Error> {
                        crate::upgrade::RescueAsset::deserialize(MapAccessDeserializer::new(map))
                            .map(RawAsset::Rescue)
                    }
                }
                d.deserialize_any(V)
            }
        }

        struct OpVisitor;
        impl<'de> Visitor<'de> for OpVisitor {
            type Value = OwnerOp;
            fn expecting(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
                f.write_str("OwnerOp object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<OwnerOp, A::Error> {
                let mut seen: u64 = 0;
                let mut kind: Option<Kind> = None;
                let mut public_key: Option<String> = None;
                let mut add: Option<Vec<PublicKey>> = None;
                let mut remove: Option<Vec<PublicKey>> = None;
                let mut token: Option<AccountId> = None;
                let mut amount: Option<U128> = None;
                let mut to: Option<AccountId> = None;
                let mut tokens: Option<Vec<AccountId>> = None;
                let mut caps: Option<Caps> = None;
                let mut allowance: Option<U128> = None;
                let mut gas_key: Option<bool> = None;
                let mut lanes: Option<u32> = None;
                let mut weekly_yocto: Option<U128> = None;
                let mut dex: Option<AccountId> = None;
                let mut label: Option<String> = None;
                let mut asset: Option<RawAsset> = None;
                let mut recipient: Option<String> = None;
                let mut recipient_type: Option<String> = None;
                let mut dest_id: Option<u32> = None;
                let mut keys: Option<Vec<String>> = None;
                let mut max_slippage_bps: Option<u16> = None;
                let mut intents: Option<AccountId> = None;
                let mut max_loss_bps: Option<u16> = None;
                let mut quote_age_s: Option<u32> = None;
                let mut cont_max_s: Option<u32> = None;
                let mut daily_cap_yocto: Option<U128> = None;
                let mut daily_cap_usd: Option<U128> = None;
                let mut force: Option<bool> = None;
                let mut deposit_address: Option<String> = None;
                let mut code_hash: Option<Base58CryptoHash> = None;
                let mut enabled: Option<bool> = None;
                let mut section: Option<String> = None;
                let mut hash: Option<Base58CryptoHash> = None;
                let mut clear_oneclick: Option<bool> = None;
                let mut items: Option<Vec<String>> = None;
                let mut all: Option<bool> = None;
                let mut on: Option<bool> = None;
                let mut id: Option<String> = None;
                let mut state: Option<crate::platform::controls::OverrideState> = None;
                let mut seq: Option<U64> = None;
                let mut bit: Option<u8> = None;
                let mut allow: Option<bool> = None;
                let mut receiver: Option<AccountId> = None;
                let mut method: Option<String> = None;
                let mut args: Option<String> = None;
                let mut deposit: Option<U128> = None;
                let mut gas: Option<U64> = None;
                let mut builder: Option<AccountId> = None;
                let mut max_fee: Option<u32> = None;
                let mut beneficiary: Option<AccountId> = None;
                let mut assets: Option<Vec<crate::close::CloseAsset>> = None;
                let mut abort: Option<bool> = None;

                #[inline(never)]
                fn nv<'de, A: MapAccess<'de>, T: Deserialize<'de>>(m: &mut A) -> Result<T, A::Error> {
                    m.next_value()
                }
                while let Some(key) = map.next_key::<Field>()? {
                    let bit_mask = b(key);
                    if seen & bit_mask != 0 {
                        return Err(de::Error::duplicate_field(FIELD_NAMES[key as usize]));
                    }
                    seen |= bit_mask;
                    match key {
                        Field::Op => kind = Some(nv(&mut map)?),
                        Field::PublicKey => public_key = Some(nv(&mut map)?),
                        Field::Add => add = Some(nv(&mut map)?),
                        Field::Remove => remove = Some(nv(&mut map)?),
                        Field::Token => token = nv(&mut map)?,
                        Field::Amount => amount = Some(nv(&mut map)?),
                        Field::To => to = Some(nv(&mut map)?),
                        Field::Tokens => tokens = Some(nv(&mut map)?),
                        Field::Caps => caps = Some(nv(&mut map)?),
                        Field::Allowance => allowance = Some(nv(&mut map)?),
                        Field::GasKey => gas_key = nv(&mut map)?,
                        Field::Lanes => lanes = nv(&mut map)?,
                        Field::WeeklyYocto => weekly_yocto = Some(nv(&mut map)?),
                        Field::Dex => dex = Some(nv(&mut map)?),
                        Field::Label => label = Some(nv(&mut map)?),
                        Field::Asset => asset = Some(nv(&mut map)?),
                        Field::Recipient => recipient = Some(nv(&mut map)?),
                        Field::RecipientType => recipient_type = Some(nv(&mut map)?),
                        Field::DestId => dest_id = Some(nv(&mut map)?),
                        Field::Keys => keys = nv(&mut map)?,
                        Field::MaxSlippageBps => max_slippage_bps = Some(nv(&mut map)?),
                        Field::Intents => intents = nv(&mut map)?,
                        Field::MaxLossBps => max_loss_bps = nv(&mut map)?,
                        Field::QuoteAgeS => quote_age_s = nv(&mut map)?,
                        Field::ContMaxS => cont_max_s = nv(&mut map)?,
                        Field::DailyCapYocto => daily_cap_yocto = nv(&mut map)?,
                        Field::DailyCapUsd => daily_cap_usd = nv(&mut map)?,
                        Field::Force => force = nv(&mut map)?,
                        Field::DepositAddress => deposit_address = Some(nv(&mut map)?),
                        Field::CodeHash => code_hash = Some(nv(&mut map)?),
                        Field::Enabled => enabled = Some(nv(&mut map)?),
                        Field::Section => section = Some(nv(&mut map)?),
                        Field::Hash => hash = Some(nv(&mut map)?),
                        Field::ClearOneclick => clear_oneclick = Some(nv(&mut map)?),
                        Field::Items => items = nv(&mut map)?,
                        Field::All => all = nv(&mut map)?,
                        Field::On => on = Some(nv(&mut map)?),
                        Field::Id => id = Some(nv(&mut map)?),
                        Field::State => state = Some(nv(&mut map)?),
                        Field::Seq => seq = nv(&mut map)?,
                        Field::Bit => bit = Some(nv(&mut map)?),
                        Field::Allow => allow = Some(nv(&mut map)?),
                        Field::Receiver => receiver = Some(nv(&mut map)?),
                        Field::Method => method = Some(nv(&mut map)?),
                        Field::Args => args = Some(nv(&mut map)?),
                        Field::Deposit => deposit = Some(nv(&mut map)?),
                        Field::Gas => gas = Some(nv(&mut map)?),
                        Field::Builder => builder = Some(nv(&mut map)?),
                        Field::MaxFee => max_fee = Some(nv(&mut map)?),
                        Field::Beneficiary => beneficiary = nv(&mut map)?,
                        Field::Assets => assets = nv(&mut map)?,
                        Field::Abort => abort = nv(&mut map)?,
                    }
                }

                let kind = kind.ok_or_else(|| de::Error::missing_field("op"))?;
                let allowed = b(Field::Op)
                    | match kind {
                        Kind::AddKey
                        | Kind::RemoveKey
                        | Kind::ClearRelayerKey
                        | Kind::AddAuthKey
                        | Kind::RemoveAuthKey => b(Field::PublicKey),
                        Kind::SwitchKeys => b(Field::Add) | b(Field::Remove),
                        Kind::Withdraw => b(Field::Token) | b(Field::Amount) | b(Field::To),
                        Kind::WithdrawAll => b(Field::To) | b(Field::Tokens),
                        Kind::WithdrawHome => b(Field::Token) | b(Field::Amount),
                        Kind::SetCaps => b(Field::Caps),
                        Kind::SetAutomationKey => {
                            b(Field::PublicKey) | b(Field::Allowance) | b(Field::GasKey) | b(Field::Lanes)
                        }
                        Kind::RevokeAutomation
                        | Kind::PauseAutomation
                        | Kind::ResumeAutomation
                        | Kind::RotateSalt
                        | Kind::CancelAutoUpgrade
                        | Kind::ClearOneclickConfig => 0,
                        Kind::SetRelayerAllowance => b(Field::WeeklyYocto),
                        Kind::ReclaimDexStorage => b(Field::Dex),
                        Kind::AddWithdrawDestination => {
                            b(Field::Label) | b(Field::Asset) | b(Field::Recipient) | b(Field::RecipientType)
                        }
                        Kind::RemoveWithdrawDestination => b(Field::DestId),
                        Kind::SetOneclickConfig => {
                            b(Field::Keys)
                                | b(Field::MaxSlippageBps)
                                | b(Field::Intents)
                                | b(Field::MaxLossBps)
                        }
                        Kind::SetRouteTerms => b(Field::QuoteAgeS) | b(Field::ContMaxS),
                        Kind::SetWithdrawCap => b(Field::DailyCapYocto) | b(Field::DailyCapUsd),
                        Kind::WithdrawFromIntents => b(Field::Token) | b(Field::Amount) | b(Field::Force),
                        Kind::WithdrawViaIntents => {
                            b(Field::Token) | b(Field::Amount) | b(Field::DepositAddress)
                        }
                        Kind::Upgrade => b(Field::CodeHash),
                        Kind::SetImplicitKey | Kind::SetAutoUpgrade | Kind::SetHybridAuth => {
                            b(Field::Enabled)
                        }
                        Kind::Rescue => b(Field::Asset),
                        Kind::ReleaseLock => b(Field::Token),
                        Kind::Accept | Kind::AcceptConfig => {
                            b(Field::Section) | b(Field::Hash) | b(Field::ClearOneclick)
                        }
                        Kind::VetoConfig | Kind::LiftVeto => b(Field::Items) | b(Field::All),
                        Kind::SetFollow => b(Field::On),
                        Kind::VenueOverride => b(Field::Id) | b(Field::State) | b(Field::Seq),
                        Kind::FeatureOverride => b(Field::Bit) | b(Field::State) | b(Field::Seq),
                        Kind::RelayerOverride => b(Field::PublicKey) | b(Field::Allow) | b(Field::Seq),
                        Kind::Call => {
                            b(Field::Receiver)
                                | b(Field::Method)
                                | b(Field::Args)
                                | b(Field::Deposit)
                                | b(Field::Gas)
                        }
                        Kind::ApproveBuilder => b(Field::Builder) | b(Field::MaxFee),
                        Kind::ReleaseStake => b(Field::Id),
                        Kind::Close => {
                            b(Field::Beneficiary) | b(Field::Assets) | b(Field::Keys) | b(Field::Abort)
                        }
                    };
                let extra = seen & !allowed;
                if extra != 0 {
                    return Err(de::Error::unknown_field(FIELD_NAMES[extra.trailing_zeros() as usize], &[]));
                }

                #[inline(never)]
                fn req<T, E: de::Error>(v: Option<T>, name: &'static str) -> Result<T, E> {
                    v.ok_or_else(|| de::Error::missing_field(name))
                }
                #[inline(never)]
                fn near_pk<E: de::Error>(v: Option<String>) -> Result<PublicKey, E> {
                    req(v, "public_key")?.parse().map_err(de::Error::custom)
                }
                #[inline(never)]
                fn auth_pk<E: de::Error>(v: Option<String>) -> Result<AuthKey, E> {
                    AuthKey::parse(&req(v, "public_key")?).map_err(de::Error::custom)
                }

                Ok(match kind {
                    Kind::AddKey => OwnerOp::AddKey { public_key: near_pk(public_key)? },
                    Kind::RemoveKey => OwnerOp::RemoveKey { public_key: near_pk(public_key)? },
                    Kind::SwitchKeys => {
                        OwnerOp::SwitchKeys { add: req(add, "add")?, remove: req(remove, "remove")? }
                    }
                    Kind::Withdraw => {
                        OwnerOp::Withdraw { token, amount: req(amount, "amount")?, to: req(to, "to")? }
                    }
                    Kind::WithdrawAll => {
                        OwnerOp::WithdrawAll { to: req(to, "to")?, tokens: req(tokens, "tokens")? }
                    }
                    Kind::WithdrawHome => OwnerOp::WithdrawHome { token, amount: req(amount, "amount")? },
                    Kind::SetCaps => OwnerOp::SetCaps { caps: req(caps, "caps")? },
                    Kind::SetAutomationKey => OwnerOp::SetAutomationKey {
                        public_key: near_pk(public_key)?,
                        allowance: req(allowance, "allowance")?,
                        gas_key,
                        lanes,
                    },
                    Kind::RevokeAutomation => OwnerOp::RevokeAutomation {},
                    Kind::PauseAutomation => OwnerOp::PauseAutomation {},
                    Kind::ResumeAutomation => OwnerOp::ResumeAutomation {},
                    Kind::ClearRelayerKey => OwnerOp::ClearRelayerKey { public_key: near_pk(public_key)? },
                    Kind::SetRelayerAllowance => {
                        OwnerOp::SetRelayerAllowance { weekly_yocto: req(weekly_yocto, "weekly_yocto")? }
                    }
                    Kind::ReclaimDexStorage => OwnerOp::ReclaimDexStorage { dex: req(dex, "dex")? },
                    Kind::AddWithdrawDestination => {
                        let RawAsset::Str(asset) = req(asset, "asset")? else {
                            return Err(de::Error::custom("expected string asset"));
                        };
                        OwnerOp::AddWithdrawDestination {
                            label: req(label, "label")?,
                            asset,
                            recipient: req(recipient, "recipient")?,
                            recipient_type: req(recipient_type, "recipient_type")?,
                        }
                    }
                    Kind::RemoveWithdrawDestination => {
                        OwnerOp::RemoveWithdrawDestination { dest_id: req(dest_id, "dest_id")? }
                    }
                    Kind::SetOneclickConfig => OwnerOp::SetOneclickConfig {
                        keys: req(keys, "keys")?,
                        max_slippage_bps: req(max_slippage_bps, "max_slippage_bps")?,
                        intents,
                        max_loss_bps,
                    },
                    Kind::SetRouteTerms => OwnerOp::SetRouteTerms { quote_age_s, cont_max_s },
                    Kind::SetWithdrawCap => OwnerOp::SetWithdrawCap { daily_cap_yocto, daily_cap_usd },
                    Kind::WithdrawFromIntents => OwnerOp::WithdrawFromIntents {
                        token: req(token, "token")?,
                        amount: req(amount, "amount")?,
                        force,
                    },
                    Kind::WithdrawViaIntents => OwnerOp::WithdrawViaIntents {
                        token: req(token, "token")?,
                        amount: req(amount, "amount")?,
                        deposit_address: req(deposit_address, "deposit_address")?,
                    },
                    Kind::Upgrade => OwnerOp::Upgrade { code_hash: req(code_hash, "code_hash")? },
                    Kind::AddAuthKey => OwnerOp::AddAuthKey { public_key: auth_pk(public_key)? },
                    Kind::RemoveAuthKey => OwnerOp::RemoveAuthKey { public_key: auth_pk(public_key)? },
                    Kind::SetImplicitKey => OwnerOp::SetImplicitKey { enabled: req(enabled, "enabled")? },
                    Kind::SetHybridAuth => OwnerOp::SetHybridAuth { enabled: req(enabled, "enabled")? },
                    Kind::RotateSalt => OwnerOp::RotateSalt {},
                    Kind::SetAutoUpgrade => OwnerOp::SetAutoUpgrade { enabled: req(enabled, "enabled")? },
                    Kind::CancelAutoUpgrade => OwnerOp::CancelAutoUpgrade {},
                    Kind::Rescue => {
                        let RawAsset::Rescue(asset) = req(asset, "asset")? else {
                            return Err(de::Error::custom("expected rescue asset"));
                        };
                        OwnerOp::Rescue { asset }
                    }
                    Kind::ReleaseLock => OwnerOp::ReleaseLock { token: req(token, "token")? },
                    Kind::Accept => OwnerOp::Accept {
                        section: req(section, "section")?,
                        hash: req(hash, "hash")?,
                        clear_oneclick: clear_oneclick.unwrap_or(false),
                    },
                    Kind::AcceptConfig => OwnerOp::AcceptConfig {
                        section: req(section, "section")?,
                        hash: req(hash, "hash")?,
                        clear_oneclick: clear_oneclick.unwrap_or(false),
                    },
                    Kind::VetoConfig => OwnerOp::VetoConfig { items, all },
                    Kind::LiftVeto => OwnerOp::LiftVeto { items, all },
                    Kind::SetFollow => OwnerOp::SetFollow { on: req(on, "on")? },
                    Kind::VenueOverride => OwnerOp::VenueOverride {
                        id: req(id, "id")?.parse().map_err(de::Error::custom)?,
                        state: req(state, "state")?,
                        seq,
                    },
                    Kind::FeatureOverride => {
                        OwnerOp::FeatureOverride { bit: req(bit, "bit")?, state: req(state, "state")?, seq }
                    }
                    Kind::RelayerOverride => OwnerOp::RelayerOverride {
                        public_key: near_pk(public_key)?,
                        allow: req(allow, "allow")?,
                        seq,
                    },
                    Kind::ClearOneclickConfig => OwnerOp::ClearOneclickConfig {},
                    Kind::Call => OwnerOp::Call {
                        receiver: req(receiver, "receiver")?,
                        method: req(method, "method")?,
                        args: req(args, "args")?,
                        deposit: req(deposit, "deposit")?,
                        gas: req(gas, "gas")?,
                    },
                    Kind::ApproveBuilder => OwnerOp::ApproveBuilder {
                        builder: req(builder, "builder")?,
                        max_fee: req(max_fee, "max_fee")?,
                    },
                    Kind::ReleaseStake => OwnerOp::ReleaseStake { id: req(id, "id")? },
                    Kind::Close => {
                        let parsed_keys = keys
                            .map(|v| {
                                v.into_iter()
                                    .map(|s| s.parse().map_err(de::Error::custom))
                                    .collect::<Result<Vec<PublicKey>, _>>()
                            })
                            .transpose()?;
                        OwnerOp::Close { beneficiary, assets, keys: parsed_keys, abort }
                    }
                })
            }
        }
        d.deserialize_map(OpVisitor)
    }
}

impl OwnerOp {
    pub fn name(&self) -> &'static str {
        match self {
            OwnerOp::AddKey { .. } => "add_key",
            OwnerOp::RemoveKey { .. } => "remove_key",
            OwnerOp::SwitchKeys { .. } => "switch_keys",
            OwnerOp::Withdraw { .. } => "withdraw",
            OwnerOp::WithdrawAll { .. } => "withdraw_all",
            OwnerOp::WithdrawHome { .. } => "withdraw_home",
            OwnerOp::SetCaps { .. } => "set_caps",
            OwnerOp::SetAutomationKey { .. } => "set_automation_key",
            OwnerOp::RevokeAutomation {} => "revoke_automation",
            OwnerOp::PauseAutomation {} => "pause_automation",
            OwnerOp::ResumeAutomation {} => "resume_automation",
            OwnerOp::ClearRelayerKey { .. } => "clear_relayer_key",
            OwnerOp::SetRelayerAllowance { .. } => "set_relayer_allowance",
            OwnerOp::ReclaimDexStorage { .. } => "reclaim_dex_storage",
            OwnerOp::AddWithdrawDestination { .. } => "add_withdraw_destination",
            OwnerOp::RemoveWithdrawDestination { .. } => "remove_withdraw_destination",
            OwnerOp::SetOneclickConfig { .. } => "set_oneclick_config",
            OwnerOp::SetRouteTerms { .. } => "set_route_terms",
            OwnerOp::SetWithdrawCap { .. } => "set_withdraw_cap",
            OwnerOp::WithdrawFromIntents { .. } => "withdraw_from_intents",
            OwnerOp::WithdrawViaIntents { .. } => "withdraw_via_intents",
            OwnerOp::Upgrade { .. } => "upgrade",
            OwnerOp::AddAuthKey { .. } => "add_auth_key",
            OwnerOp::RemoveAuthKey { .. } => "remove_auth_key",
            OwnerOp::SetImplicitKey { .. } => "set_implicit_key",
            OwnerOp::SetHybridAuth { .. } => "set_hybrid_auth",
            OwnerOp::RotateSalt {} => "rotate_salt",
            OwnerOp::SetAutoUpgrade { .. } => "set_auto_upgrade",
            OwnerOp::CancelAutoUpgrade {} => "cancel_auto_upgrade",
            OwnerOp::Rescue { .. } => "rescue",
            OwnerOp::ReleaseLock { .. } => "release_lock",
            OwnerOp::Accept { .. } => "accept",
            OwnerOp::AcceptConfig { .. } => "accept_config",
            OwnerOp::VetoConfig { .. } => "veto_config",
            OwnerOp::LiftVeto { .. } => "lift_veto",
            OwnerOp::SetFollow { .. } => "set_follow",
            OwnerOp::VenueOverride { .. } => "venue_override",
            OwnerOp::FeatureOverride { .. } => "feature_override",
            OwnerOp::RelayerOverride { .. } => "relayer_override",
            OwnerOp::ClearOneclickConfig {} => "clear_oneclick_config",
            OwnerOp::Call { .. } => "call",
            OwnerOp::ApproveBuilder { .. } => "approve_builder",
            OwnerOp::ReleaseStake { .. } => "release_stake",
            OwnerOp::Close { .. } => "close",
        }
    }

    /// The op as the summary (event, `owner_signed_check`) names it: key ops carry the key and
    /// its kind, so a monitor sees exactly which key an owner signature installed.
    pub fn summary(&self) -> String {
        match self {
            OwnerOp::AddKey { public_key } => format!("add_key {} device", String::from(public_key)),
            // every device key it adds and removes
            OwnerOp::SwitchKeys { add, remove } => {
                let keys = |v: &Vec<PublicKey>| {
                    if v.is_empty() {
                        "none".to_string()
                    } else {
                        v.iter().map(String::from).collect::<Vec<_>>().join(",")
                    }
                };
                format!("switch_keys add {} remove {}", keys(add), keys(remove))
            }
            OwnerOp::SetAutomationKey { public_key, allowance, gas_key, lanes } => {
                let pk = String::from(public_key);
                if gas_key.unwrap_or(false) {
                    let default_lanes =
                        crate::platform::model::LIMITS[crate::platform::model::L_GAS_KEY_NONCES].default as u32;
                    format!("set_automation_key {pk} automation gas lanes {}", lanes.unwrap_or(default_lanes))
                } else {
                    format!("set_automation_key {pk} automation allowance {}", allowance.0)
                }
            }
            OwnerOp::AddAuthKey { public_key } => format!("add_auth_key {public_key} auth"),
            // outflows name what leaves and where (first word stays the op name)
            OwnerOp::Withdraw { token, amount, to } => {
                format!("withdraw {} {} to {to}", amount.0, token.as_ref().map_or("near", |t| t.as_str()))
            }
            OwnerOp::WithdrawHome { token, amount } => {
                format!("withdraw_home {} {}", amount.0, token.as_ref().map_or("near", |t| t.as_str()))
            }
            OwnerOp::WithdrawViaIntents { token, amount, deposit_address } => {
                format!("withdraw_via_intents {} {token} to {deposit_address}", amount.0)
            }
            // v1.7 (WP4, A-13 / UNR-C-10): every destination and key an op names
            OwnerOp::WithdrawAll { to, tokens } => format!(
                "withdraw_all to {to} tokens {}",
                if tokens.is_empty() { "none".to_string() } else { list(tokens.iter().map(|t| t.as_str())) }
            ),
            OwnerOp::AddWithdrawDestination { label, asset, recipient, recipient_type } => {
                format!("add_withdraw_destination {asset} to {recipient} {recipient_type} label {label}")
            }
            OwnerOp::SetOneclickConfig { keys, max_slippage_bps, intents, max_loss_bps } => format!(
                "set_oneclick_config keys {} intents {} max_slippage_bps {max_slippage_bps} max_loss_bps {}",
                list(keys.iter().map(|k| k.as_str())),
                intents.as_ref().map_or("default", |v| v.as_str()),
                max_loss_bps.map_or("default".to_string(), |b| b.to_string())
            ),
            OwnerOp::Call { receiver, method, args, deposit, gas } => format!(
                "call {receiver} {method} deposit {} gas {} args {}",
                deposit.0,
                gas.0,
                oa::hex(&env::sha256_array(args.as_bytes()))
            ),
            // config controls name what they change (A-13); `accept` reads as the carried consent's
            // own summary (controls::Accept::summary)
            OwnerOp::Accept { section, hash, clear_oneclick }
            | OwnerOp::AcceptConfig { section, hash, clear_oneclick } => format!(
                "{} {section} {}{}",
                self.name(),
                String::from(hash),
                if *clear_oneclick { " clear_oneclick" } else { "" }
            ),
            OwnerOp::VetoConfig { items, all } | OwnerOp::LiftVeto { items, all } => {
                format!("{} {}", self.name(), items_summary(items, all))
            }
            OwnerOp::SetFollow { on } => format!("set_follow {}", if *on { "on" } else { "off" }),
            // an allow covers all four venue flags and later section switch-offs (as built 8):
            // the signing screen says so
            OwnerOp::VenueOverride { id, state, seq } => format!(
                "venue_override {id} {}{}",
                state.name(),
                allow_wording(state, seq, " (all four flags: enabled, orderable, chain_leg, relayer; and later section switch-offs)")
            ),
            OwnerOp::FeatureOverride { bit, state, seq } => format!(
                "feature_override {} {}{}",
                crate::platform::model::FEATURES.get(*bit as usize).copied().unwrap_or("unknown"),
                state.name(),
                allow_wording(state, seq, " (and later section switch-offs)")
            ),
            OwnerOp::RelayerOverride { public_key, allow, seq } => format!(
                "relayer_override {} {}{}",
                String::from(public_key),
                if *allow { "allow" } else { "platform" },
                seq.filter(|_| *allow).map(|s| format!(" seq {}", s.0)).unwrap_or_default()
            ),
            // C70-15: one arm per op, no fallback, so a new op without a summary doesn't compile.
            // Keys, code hash, caps, amounts and ids as they are signed; `None` = unchanged.
            OwnerOp::RemoveKey { public_key } | OwnerOp::ClearRelayerKey { public_key } => {
                format!("{} {}", self.name(), String::from(public_key))
            }
            OwnerOp::RemoveAuthKey { public_key } => format!("remove_auth_key {public_key}"),
            OwnerOp::SetCaps { caps } => format!(
                "set_caps max_trade_yocto {} daily_cap_yocto {}",
                caps.max_trade_yocto.0, caps.daily_cap_yocto.0
            ),
            OwnerOp::SetRelayerAllowance { weekly_yocto } => {
                format!("set_relayer_allowance weekly_yocto {}", weekly_yocto.0)
            }
            OwnerOp::ReclaimDexStorage { dex } => format!("reclaim_dex_storage {dex}"),
            // v1.7 (C70-40): who may charge, and how much (tenths of a basis point; 0 = revoke)
            OwnerOp::ApproveBuilder { builder, max_fee } => format!("approve_builder {builder} max_fee {max_fee}"),
            OwnerOp::ReleaseStake { id } => format!("release_stake {id}"),
            OwnerOp::Close { beneficiary, assets, keys, abort } => {
                if abort.unwrap_or(false) {
                    "close abort".to_string()
                } else {
                    let b = beneficiary.as_ref().map_or("default", |a| a.as_str());
                    let a = assets.as_ref().map_or_else(
                        || "none".to_string(),
                        |v| {
                            if v.is_empty() {
                                "none".to_string()
                            } else {
                                v.iter().map(crate::close::CloseAsset::summary).collect::<Vec<_>>().join(",")
                            }
                        },
                    );
                    let k = keys.as_ref().map_or_else(
                        || "none".to_string(),
                        |v| {
                            if v.is_empty() {
                                "none".to_string()
                            } else {
                                v.iter().map(String::from).collect::<Vec<_>>().join(",")
                            }
                        },
                    );
                    format!(
                        "close beneficiary {b} assets {a} keys {k}{}",
                        if beneficiary.is_some() { " deletes_account" } else { "" }
                    )
                }
            }
            OwnerOp::RemoveWithdrawDestination { dest_id } => format!("remove_withdraw_destination {dest_id}"),
            OwnerOp::SetRouteTerms { quote_age_s, cont_max_s } => format!(
                "set_route_terms quote_age_s {} cont_max_s {}",
                unchanged(quote_age_s.map(|v| v.to_string())),
                unchanged(cont_max_s.map(|v| v.to_string()))
            ),
            OwnerOp::SetWithdrawCap { daily_cap_yocto, daily_cap_usd } => format!(
                "set_withdraw_cap daily_cap_yocto {} daily_cap_usd {}",
                unchanged(daily_cap_yocto.map(|v| v.0.to_string())),
                unchanged(daily_cap_usd.map(|v| v.0.to_string()))
            ),
            OwnerOp::WithdrawFromIntents { token, amount, force } => format!(
                "withdraw_from_intents {} {token}{}",
                amount.0,
                if force.unwrap_or(false) { " force" } else { "" }
            ),
            OwnerOp::Upgrade { code_hash } => format!("upgrade {}", String::from(code_hash)),
            OwnerOp::ReleaseLock { token } => format!("release_lock {token}"),
            OwnerOp::SetImplicitKey { enabled }
            | OwnerOp::SetAutoUpgrade { enabled }
            | OwnerOp::SetHybridAuth { enabled } => {
                format!("{} {}", self.name(), if *enabled { "on" } else { "off" })
            }
            OwnerOp::Rescue { asset } => match asset {
                crate::upgrade::RescueAsset::Ft { contract, amount } => format!("rescue ft {} {contract}", amount.0),
                crate::upgrade::RescueAsset::Mt { contract, token_id, amount } => {
                    format!("rescue mt {} {contract} {token_id}", amount.0)
                }
                crate::upgrade::RescueAsset::Nft { contract, token_id } => format!("rescue nft {contract} {token_id}"),
            },
            // no fields beyond the name
            OwnerOp::RevokeAutomation {}
            | OwnerOp::PauseAutomation {}
            | OwnerOp::ResumeAutomation {}
            | OwnerOp::RotateSalt {}
            | OwnerOp::CancelAutoUpgrade {}
            | OwnerOp::ClearOneclickConfig {} => self.name().to_string(),
        }
    }
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct SignedCheck {
    pub owner: AccountId,
    pub standard: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_key: Option<String>,
    pub ops: Vec<String>,
    /// v1.7: the carried consent next to the ops, if any.
    pub accept: Option<String>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct OwnerAuthView {
    pub kind: OwnerKind,
    pub home: Home,
    pub signed_enabled: bool,
    pub implicit_enabled: bool,
    pub auth_keys: Vec<String>,
    pub salt: String,
    pub nonces_live: u32,
    /// true: withdraw_to_owner / withdraw_home go to the owner's intents.near balance
    pub intents_home: bool,
    /// v1.7 (WP4, A-14): the auth keys that signed an accepted payload; left out while there are none
    /// (so the view of an account that never proved one stays 1.6.0's, plan §5.1 U4)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proven_keys: Vec<String>,
    /// v1.7 Stage B: opt-in hybrid PQ mode (omitted when false so existing JSON stays identical).
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub pq_hybrid: bool,
}

/// Checks 1–6 of spec §4.2 passed (nothing written yet).
struct Checked {
    standard: &'static str,
    key: AuthKey,
    pq_key: Option<AuthKey>,
    ops: Vec<OwnerOp>,
    accept: Option<crate::platform::controls::Accept>,
    nonce: [u8; 32],
    nonce_expires: u64,
}

impl TradingAccount {
    /// v1.7 (UNR-E-29): context-aware signing summary used by `owner_signed` and `owner_signed_check`.
    /// Reflects the effective `L_GAS_KEY_NONCES` default on `SetAutomationKey` and emits
    /// `deletes_account` on `Close` whenever the close will delete the account (explicit beneficiary,
    /// Named account default beneficiary, or active `CloseState` with a beneficiary).
    pub(crate) fn op_summary(&self, op: &OwnerOp) -> String {
        match op {
            OwnerOp::SetAutomationKey { public_key, allowance, gas_key, lanes } if gas_key.unwrap_or(false) => {
                let default_lanes = self
                    .dispatch_tolerant()
                    .map_or(
                        crate::platform::model::LIMITS[crate::platform::model::L_GAS_KEY_NONCES].default,
                        |d| d.limit(crate::platform::model::L_GAS_KEY_NONCES),
                    ) as u32;
                let _ = allowance;
                format!(
                    "set_automation_key {} automation gas lanes {}",
                    String::from(public_key),
                    lanes.unwrap_or(default_lanes)
                )
            }
            OwnerOp::Close { beneficiary, abort, .. } if !abort.unwrap_or(false) => {
                let mut s = op.summary();
                let deletes = beneficiary.is_some()
                    || !self.home_is_intents()
                    || crate::close::load_close().is_some_and(|c| c.beneficiary.is_some());
                if deletes && !s.ends_with(" deletes_account") {
                    s.push_str(" deletes_account");
                }
                s
            }
            _ => op.summary(),
        }
    }
}

#[near]
impl TradingAccount {
    pub fn get_owner_auth(&self) -> OwnerAuthView {
        let a = owner_auth(&self.owner);
        OwnerAuthView {
            kind: a.kind,
            home: a.home,
            signed_enabled: a.signed_enabled,
            implicit_enabled: a.implicit_enabled,
            auth_keys: a.auth_keys.iter().map(|k| k.to_string()).collect(),
            salt: oa::hex(&a.salt),
            nonces_live: nonces().live(env::block_timestamp()) as u32,
            intents_home: a.intents_home,
            proven_keys: proven().iter().map(|k| k.to_string()).collect(),
            pq_hybrid: hybrid_auth(),
        }
    }

    /// v1.6: new salt: every signed but unsubmitted payload is void.
    #[payable]
    pub fn owner_rotate_salt(&mut self) {
        self.assert_owner();
        self.rotate_salt();
        crate::platform::controls::carry_from_input();
    }
}

crate::near_json! {
    /// v1.6 (spec §4.2): runs owner ops the owner signed in a near/intents MultiPayload. Any
    /// caller (the relayer pays gas); the predecessor and deposit are never read.
    pub fn owner_signed(&mut self, signed: MultiPayload) {
        let c = self.check_signed(&signed);
        let now = env::block_timestamp();
        // 6: marked before dispatch; a failing op reverts the receipt, mark included
        let mut st = nonces();
        let was = nonce_floor();
        let mut floor = was;
        ok(st.insert(c.nonce, c.nonce_expires, &mut floor, now));
        env::storage_write(K_OWNER_NONCES, &near_sdk::borsh::to_vec(&st).unwrap_or_else(|_| fail("E_STATE")));
        // C70-16 (M5): written only when an eviction raised it
        if floor != was {
            env::storage_write(K_NONCE_FLOOR, &floor.to_le_bytes());
        }
        // v1.7 (WP4, A-14): an auth key that signed an accepted payload is proven (before the ops: a
        // `set_implicit_key{false}` it signs may rest on it). Its event is logged only after every op
        // ran (WP0): a failing op reverts the proof, but a failed receipt's earlier logs still show
        let a = owner_auth(&self.owner);
        let mut p = proven();
        let newly_key = a.auth_keys.contains(&c.key) && !p.contains(&c.key);
        if newly_key {
            p.push(c.key.clone());
        }
        let mut newly_pq = false;
        if let Some(ref pq) = c.pq_key {
            if a.auth_keys.contains(pq) && !p.contains(pq) {
                p.push(pq.clone());
                newly_pq = true;
            }
        }
        if newly_key || newly_pq {
            save_proven(&p);
        }
        // 8: the envelope event first, then each op's own events
        let names: Vec<String> = c.ops.iter().map(|o| jstr(&self.op_summary(o))).collect();
        // v1.7: the carried consent, when one rides next to the ops
        let accept = c.accept.as_ref().map(|a| format!(",\"accept\":{}", a.json())).unwrap_or_default();
        let pq_key_field =
            c.pq_key.as_ref().map(|pq| format!(",\"pq_key\":\"{pq}\"")).unwrap_or_default();
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_signed\",\"data\":{{\"standard\":\"{}\",\"key\":\"{}\"{pq_key_field},\"ops\":[{}],\"nonce\":\"{}\"{accept}}}}}",
            c.standard,
            c.key,
            names.join(","),
            near_sdk::base64::Engine::encode(&near_sdk::base64::engine::general_purpose::STANDARD, c.nonce)
        ));
        // 7
        let sets_own_1c = c.ops.iter().any(|o| matches!(o, OwnerOp::SetOneclickConfig { .. }));
        let implicit_in_call = c.key.classical_kind() == Some(a.kind)
            && c.key.classical_implicit_id().as_deref() == Some(self.owner.as_str());
        let mut sync = 0u32;
        for op in c.ops {
            self.dispatch_owner_op(op, &mut sync, implicit_in_call);
        }
        // review n1: not for a key the same payload removed
        if newly_key || newly_pq {
            let after = owner_auth(&self.owner).auth_keys;
            if newly_key && after.contains(&c.key) {
                auth_key_event("auth_key_proven", &c.key);
            }
            if let Some(pq) = c.pq_key.as_ref().filter(|pq| newly_pq && after.contains(pq)) {
                auth_key_event("auth_key_proven", pq);
            }
        }
        // v1.7 (plan §3.3 `oa`; 5c review N2, N6): the carried consent is stored after the ops, from
        // the liquid NEAR they left; it never makes the call fail, and a clear_oneclick beside a
        // set_oneclick_config is ignored (it would undo that op)
        if let Some(a) = c.accept {
            crate::platform::controls::carry_beside(a, sets_own_1c);
        }
        // v1.7 (5c re-check Minor): the one sync the ops wanted, after all of them, if it fits
        crate::platform::controls::finish_owner_sync(sync, 0);
    }

    /// v1.6: checks 1–6 of `owner_signed` without writing (the engine's simulate step).
    pub fn owner_signed_check(&self, signed: MultiPayload) -> SignedCheck {
        let c = self.check_signed(&signed);
        SignedCheck {
            owner: self.owner.clone(),
            standard: c.standard.into(),
            key: c.key.to_string(),
            pq_key: c.pq_key.map(|k| k.to_string()),
            ops: c.ops.iter().map(|o| self.op_summary(o)).collect(),
            accept: c.accept.as_ref().map(|a| a.summary()),
        }
    }

    /// v1.7 (WP4, X-04 / Q12): an auth (backup) key, through the predecessor door too, so a
    /// NEAR-wallet (Named) owner can add one with its wallet (1 yocto).
    #[payable]
    pub fn owner_add_auth_key(&mut self, public_key: AuthKey) {
        self.assert_owner();
        self.add_auth_key(public_key);
        crate::platform::controls::carry_from_input();
    }

    #[payable]
    pub fn owner_remove_auth_key(&mut self, public_key: AuthKey) {
        self.assert_owner();
        self.remove_auth_key(public_key, false);
        crate::platform::controls::carry_from_input();
    }

    /// v1.7 (WP4, X-05 / Q11): the owner escape call (1 yocto); `call_body` has the rules.
    #[payable]
    pub fn owner_call(&mut self, receiver: AccountId, method: String, args: String, deposit: U128, gas: U64) {
        self.assert_owner();
        self.call_body(receiver, method, args, deposit.0, gas.0);
        crate::platform::controls::carry_from_input();
    }

    /// v1.6: the owner's own home (Named: its NEAR account; signer kinds: its intents.near
    /// balance), no caps. Native NEAR keeps RESERVE.
    #[payable]
    pub fn owner_withdraw_home(&mut self, token: Option<AccountId>, amount: U128) {
        self.assert_owner();
        self.withdraw_home(token, amount.0);
        crate::platform::controls::carry_from_input();
    }

    /// v1.6: turn owner signatures on/off (spec §3: off by default for NEAR implicit owners).
    /// v1.7 (WP4, X-04 / Q12): a Named (NEAR-wallet) owner too: its signed door then takes its auth
    /// (backup) keys only, never a key implied by its id (it has none).
    #[payable]
    pub fn owner_set_signed_enabled(&mut self, enabled: bool) {
        self.assert_owner();
        crate::close::assert_not_closing();
        if !enabled && hybrid_auth() {
            fail(oa::E_HYBRID_REQUIRED);
        }
        let mut a = owner_auth(&self.owner);
        a.signed_enabled = enabled;
        save_owner_auth(&a);
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"signed_enabled_set\",\"data\":{{\"enabled\":{enabled}}}}}"
        ));
        crate::platform::controls::carry_from_input();
    }

    /// v1.7 Stage B: toggle opt-in hybrid PQ mode (`classical AND ML-DSA-65`) via predecessor door.
    #[payable]
    pub fn owner_set_hybrid_auth(&mut self, enabled: bool) {
        self.assert_owner();
        self.set_hybrid_auth(enabled, false);
        crate::platform::controls::carry_from_input();
    }

    /// v1.6: settles a home send into intents.near (`used` as ft_resolve_transfer reports it; a
    /// refund stays in this account). Never panics.
    #[private]
    pub fn on_home_sent(&mut self, token: String, amount: U128) {
        let used = match env::promise_result_checked(0, 128) {
            Err(PromiseError::Failed) => 0,
            Err(_) => amount.0,
            Ok(b) => serde_json::from_slice::<U128>(&b).map_or(amount.0, |u| u.0.min(amount.0)),
        };
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_withdraw\",\"data\":{{\"token\":{},\"amount\":\"{}\",\"to\":{},\"ok\":{},\"used\":\"{used}\"}}}}",
            jstr(&token),
            amount.0,
            jstr(&format!("intents:{}", self.owner)),
            used == amount.0
        ));
    }

    /// v1.6 (signed upgrade): upgrades only to a code hash the factory approves now
    /// (`get_approved_code_hashes()`, factory 1.3.0: the configured hash when it is flagged
    /// signed). A failed read, a foreign or a stale hash, or work in flight (R2-09) is refused
    /// (`upgrade_refused`). The upgrade batch ends with the old-code guard.
    #[private]
    pub fn on_upgrade_checked(&mut self, code_hash: Base58CryptoHash) {
        let want = String::from(&code_hash);
        let approved = env::promise_result_checked(0, 4_096)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok());
        let reason = match &approved {
            // C70-66: only a callback older code scheduled reaches here with one (`signed_upgrade` refuses first)
            _ if crate::upgrade::earlier_release(&code_hash.into()) => Some("earlier_release"),
            None => Some("factory_unreadable"),
            Some(v) if !v.contains(&want) => Some("not_approved"),
            // R2-09, as the permissionless apply
            _ if crate::upgrade::in_flight() => Some("in_flight"),
            _ if crate::close::is_closing() => Some("closing"),
            // v1.7 (WP4, A-12 / UNR-C-17): as the auto-apply's callback, migrate can't be starved
            _ if env::prepaid_gas() < Gas::from_tgas(crate::upgrade::MIN_APPLY_CB_GAS) => Some("low_gas"),
            _ => None,
        };
        if let Some(r) = reason {
            env::log_str(&format!(
                "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"upgrade_refused\",\"data\":{{\"code_hash\":\"{want}\",\"reason\":\"{r}\"}}}}"
            ));
            return;
        }
        // one batch = atomic: code without on_code_installed (the old-code guard) reverts the
        // whole upgrade; migrate gets all leftover gas (F-02)
        crate::upgrade::guarded_upgrade_batch(code_hash.into());
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"upgrade_started\",\"data\":{{\"code_hash\":\"{want}\"}}}}"
        ));
    }
}

impl TradingAccount {
    fn check_signed(&self, signed: &MultiPayload) -> Checked {
        let owner = self.owner.as_str();
        // 1 (v1.7, WP4, X-04: a Named owner too, with its auth keys only: step 4)
        let auth = owner_auth(&self.owner);
        if !auth.signed_enabled {
            fail("E_SIGNED_DISABLED");
        }
        if hybrid_auth() && !matches!(signed, MultiPayload::Hybrid { .. }) {
            fail(oa::E_HYBRID_REQUIRED);
        }
        // 2 (v1.7: at most one carried consent rides next to the ops; it is not an op)
        let body: oa::Body<Vec<OwnerOp>> = ok(oa::parse_ops(signed));
        let mut ops = vec![];
        let mut accept = None;
        for item in body.items {
            match item {
                OwnerOp::Accept { .. } if accept.is_some() => fail(oa::E_PAYLOAD),
                OwnerOp::Accept { section, hash, clear_oneclick } => {
                    accept = Some(crate::platform::controls::Accept { section, hash, clear_oneclick })
                }
                o => ops.push(o),
            }
        }
        let n = ops.len();
        let alone = ops.iter().any(|o| {
            matches!(
                o,
                OwnerOp::Upgrade { .. }
                    | OwnerOp::WithdrawAll { .. }
                    | OwnerOp::SwitchKeys { .. }
                    | OwnerOp::Close { .. }
            )
        });
        if n == 0 || n > MAX_OPS || (alone && n > 1) {
            fail("E_OPS");
        }
        if accept.is_some() {
            if crate::close::is_closing() {
                fail("E_CLOSING");
            }
            if ops.iter().any(|o| matches!(o, OwnerOp::Close { .. })) {
                fail("E_OPS");
            }
        }
        // v1.7 (WP6s): a switch's own rules, here too so the simulate view (`owner_signed_check`, which runs no body)
        // refuses what the call refuses; the body checks again for the predecessor door. Same for withdraw_all `to`.
        for o in &ops {
            match o {
                OwnerOp::SwitchKeys { add, remove } => self.check_switch(add, remove),
                OwnerOp::WithdrawAll { to, .. } => self.check_withdraw_all_to(to),
                OwnerOp::Close { beneficiary, assets, keys, abort } => self.check_close_op(
                    beneficiary.as_ref(),
                    assets.as_deref(),
                    keys.as_deref(),
                    *abort,
                ),
                _ => {}
            }
        }
        // 3
        let verified = ok(oa::verify_sig(signed));
        // 4: an auth key (any curve), else the owner's own implied classical key. Post-quantum
        // keys (`MlDsa65Hash`) have no implied owner id and must be registered in `auth_keys`.
        if verified.key.is_post_quantum() {
            if !auth.auth_keys.contains(&verified.key) {
                fail("E_NOT_OWNER");
            }
        } else if !auth.auth_keys.contains(&verified.key) {
            if verified.key.classical_kind() != Some(auth.kind) {
                fail("E_OWNER_KIND");
            }
            if !auth.implicit_enabled || verified.key.classical_implicit_id().as_deref() != Some(owner) {
                fail("E_NOT_OWNER");
            }
        }
        if let Some(ref pq) = verified.pq_key {
            if !auth.auth_keys.contains(pq) {
                fail("E_NOT_OWNER");
            }
        }
        // 5
        if body.signer_id != owner {
            fail("E_NOT_OWNER");
        }
        if body.verifying_contract != env::current_account_id().as_str() {
            fail("E_VERIFYING_CONTRACT");
        }
        let now = env::block_timestamp();
        ok(oa::check_deadline(body.deadline_ns, now, oa::OWNER_PAYLOAD_TTL_NS));
        // 6
        let nonce_expires = ok(oa::check_nonce(&body.nonce, &auth.salt, body.deadline_ns, now));
        ok(nonces().check(&body.nonce, nonce_expires, nonce_floor(), now));
        Checked {
            standard: signed.standard().as_str(),
            key: verified.key,
            pq_key: verified.pq_key,
            ops,
            accept,
            nonce: body.nonce,
            nonce_expires,
        }
    }

    /// One op = the body the matching `owner_*` method runs. New ops slot in here.
    /// `sync`: set when an op wants a sync at the end of the call (an explicit accept);
    /// `owner_signed` starts at most one, after every op.
    fn dispatch_owner_op(&mut self, op: OwnerOp, sync: &mut u32, implicit_in_call: bool) {
        match op {
            OwnerOp::AddKey { public_key } => self.add_key(public_key, KeyKind::FunctionCall),
            OwnerOp::RemoveKey { public_key } => self.remove_key(public_key),
            OwnerOp::SwitchKeys { add, remove } => self.switch_keys(add, remove),
            OwnerOp::Withdraw { token, amount, to } => self.send(token, amount.0, to, false),
            OwnerOp::WithdrawAll { to, tokens } => self.withdraw_all(to, tokens),
            OwnerOp::WithdrawHome { token, amount } => self.withdraw_home(token, amount.0),
            OwnerOp::SetCaps { caps } => self.set_caps(caps),
            OwnerOp::SetAutomationKey { public_key, allowance, gas_key, lanes } => {
                self.set_automation_key(public_key, allowance, gas_key.unwrap_or(false), lanes)
            }
            OwnerOp::RevokeAutomation {} => self.revoke(),
            OwnerOp::PauseAutomation {} => self.pause(true),
            OwnerOp::ResumeAutomation {} => self.resume(true),
            OwnerOp::ClearRelayerKey { public_key } => self.clear_relayer_key(public_key),
            OwnerOp::SetRelayerAllowance { weekly_yocto } => self.set_relayer_allowance(weekly_yocto),
            OwnerOp::ReclaimDexStorage { dex } => self.reclaim_dex_storage(dex),
            OwnerOp::AddWithdrawDestination { label, asset, recipient, recipient_type } => {
                self.add_withdraw_destination(label, asset, recipient, recipient_type);
            }
            OwnerOp::RemoveWithdrawDestination { dest_id } => remove_dest(dest_id, "owner"),
            OwnerOp::SetRouteTerms { quote_age_s, cont_max_s } => {
                self.set_route_terms(quote_age_s, cont_max_s)
            }
            OwnerOp::SetOneclickConfig { keys, max_slippage_bps, intents, max_loss_bps } => {
                self.set_oneclick_config(keys, max_slippage_bps, intents, max_loss_bps)
            }
            OwnerOp::SetWithdrawCap { daily_cap_yocto, daily_cap_usd } => {
                self.set_withdraw_cap(daily_cap_yocto, daily_cap_usd)
            }
            OwnerOp::WithdrawFromIntents { token, amount, force } => {
                self.owner_intents_to_self(token, amount.0, force.unwrap_or(false))
            }
            OwnerOp::WithdrawViaIntents { token, amount, deposit_address } => {
                self.withdraw_via_intents(token, amount, deposit_address)
            }
            OwnerOp::Upgrade { code_hash } => self.signed_upgrade(code_hash),
            OwnerOp::AddAuthKey { public_key } => self.add_auth_key(public_key),
            OwnerOp::RemoveAuthKey { public_key } => self.remove_auth_key(public_key, implicit_in_call),
            OwnerOp::SetImplicitKey { enabled } => self.set_implicit_key(enabled),
            OwnerOp::SetHybridAuth { enabled } => self.set_hybrid_auth(enabled, implicit_in_call),
            OwnerOp::RotateSalt {} => self.rotate_salt(),
            OwnerOp::SetAutoUpgrade { enabled } => self.set_auto_upgrade(enabled),
            OwnerOp::CancelAutoUpgrade {} => crate::upgrade::veto("owner"),
            OwnerOp::Rescue { asset } => self.rescue(asset),
            OwnerOp::ReleaseLock { token } => crate::chain::release_lock(token.as_str()),
            OwnerOp::AcceptConfig { section, hash, clear_oneclick } => {
                *sync |=
                    self.accept_config(crate::platform::controls::Accept { section, hash, clear_oneclick })
            }
            // taken out by check_signed (not an op); carried if it ever got here
            OwnerOp::Accept { section, hash, clear_oneclick } => {
                crate::platform::controls::carry(crate::platform::controls::Accept {
                    section,
                    hash,
                    clear_oneclick,
                })
            }
            OwnerOp::VetoConfig { items, all } => crate::platform::controls::veto(items, all, "owner"),
            OwnerOp::LiftVeto { items, all } => crate::platform::controls::lift_veto(items, all),
            OwnerOp::SetFollow { on } => crate::platform::controls::set_follow(on, "owner"),
            OwnerOp::VenueOverride { id, state, seq } => self.venue_override(id, state, seq),
            OwnerOp::FeatureOverride { bit, state, seq } => self.feature_override(bit, state, seq),
            OwnerOp::RelayerOverride { public_key, allow, seq } => {
                self.relayer_override(public_key, allow, seq)
            }
            OwnerOp::ClearOneclickConfig {} => crate::platform::controls::clear_oneclick_config(),
            OwnerOp::Call { receiver, method, args, deposit, gas } => {
                self.call_body(receiver, method, args, deposit.0, gas.0)
            }
            OwnerOp::ApproveBuilder { builder, max_fee } => self.approve_builder_door(builder, max_fee),
            OwnerOp::ReleaseStake { id } => self.release_stake_body(id),
            OwnerOp::Close { beneficiary, assets, keys, abort } => {
                self.close_account_entry(beneficiary, assets, keys, abort)
            }
        }
    }

    /// Signed door only: never an earlier release (C70-66); the factory must approve `code_hash` now (checked async).
    fn signed_upgrade(&mut self, code_hash: Base58CryptoHash) {
        crate::close::assert_not_closing();
        // C70-66 (D11, forward only): never an earlier release's code, refused in this receipt (the nonce stays
        // unused); the owner's predecessor door `owner_upgrade` still installs one
        if crate::upgrade::earlier_release(&code_hash.into()) {
            fail("E_EARLIER_RELEASE");
        }
        // v1.7 (WP4, A-12 / UNR-C-17): the apply's gas floor, checked in this receipt so a starved
        // upgrade reverts with its nonce unused (1.6.0 relied on the engine's 300 TGas)
        if env::prepaid_gas() < Gas::from_tgas(crate::upgrade::MIN_APPLY_GAS) {
            fail("E_APPLY_GAS");
        }
        // R2-09: never under an in-flight settle, route or pending order fire (again in the
        // callback: work may start meanwhile)
        crate::upgrade::assert_not_in_flight();
        let me = env::current_account_id();
        let factory: AccountId = me
            .as_str()
            .split_once('.')
            .and_then(|(_, f)| f.parse().ok())
            .unwrap_or_else(|| fail("E_NO_FACTORY"));
        Promise::new(factory)
            .function_call(
                "get_approved_code_hashes",
                b"{}".to_vec(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_FACTORY_VIEW),
            )
            .then(Promise::new(me).function_call_weight(
                "on_upgrade_checked",
                format!("{{\"code_hash\":\"{}\"}}", String::from(&code_hash)).into_bytes(),
                NearToken::from_yoctonear(0),
                Gas::from_tgas(GAS_UPGRADE_CB),
                GasWeight(1),
            ))
            .detach();
    }

    /// v1.7 (WP4, X-04): any owner kind (a Named owner's backup key signs through the signed door).
    fn add_auth_key(&mut self, pk: AuthKey) {
        crate::close::assert_not_closing();
        let mut a = owner_auth(&self.owner);
        let small = matches!(&pk, AuthKey::Ed25519(k) if oa::is_small_order_ed25519(k));
        if small
            || a.auth_keys.contains(&pk)
            || pk.classical_implicit_id().as_deref() == Some(self.owner.as_str())
        {
            fail("E_BAD_AUTH_KEY");
        }
        if a.auth_keys.len() >= oa::MAX_AUTH_KEYS {
            fail("E_AUTH_KEYS_FULL");
        }
        auth_key_event("auth_key_added", &pk);
        a.auth_keys.push(pk);
        save_owner_auth(&a);
    }

    /// v1.7 (WP4, A-14; Stage B hybrid anti-lockout): with hybrid on, removing the last proven PQ
    /// key OR the last active classical signing path is refused (`E_LAST_KEY`); with hybrid off and
    /// implicit disabled, the last proven auth key of any kind cannot be removed.
    fn remove_auth_key(&mut self, pk: AuthKey, implicit_in_call: bool) {
        crate::close::assert_not_closing();
        let mut a = owner_auth(&self.owner);
        let n = a.auth_keys.len();
        a.auth_keys.retain(|k| *k != pk);
        if a.auth_keys.len() == n {
            fail("E_NO_KEY");
        }
        let mut p = proven();
        p.retain(|k| *k != pk);
        if hybrid_auth() {
            if !has_proven_pq(&a, &p) || !has_active_classical(&a, &p, implicit_in_call) {
                fail("E_LAST_KEY");
            }
        } else if !a.implicit_enabled && !a.auth_keys.iter().any(|k| p.contains(k)) {
            fail("E_LAST_KEY");
        }
        save_owner_auth(&a);
        save_proven(&p);
        auth_key_event("auth_key_removed", &pk);
    }

    /// v1.7 (WP4; Stage B hybrid anti-lockout): off needs a PROVEN auth key (A-14), and while
    /// hybrid is on requires a proven CLASSICAL auth key so the classical side of `Hybrid` stays
    /// satisfiable (to move to pure PQ-only, disable `hybrid_auth` first, then disable implicit).
    fn set_implicit_key(&mut self, enabled: bool) {
        crate::close::assert_not_closing();
        let mut a = owner_auth(&self.owner);
        if a.kind == OwnerKind::Named {
            fail("E_OWNER_KIND");
        }
        let p = proven();
        if !enabled {
            let has_backup = if hybrid_auth() {
                a.auth_keys.iter().any(|k| !k.is_post_quantum() && p.contains(k))
            } else {
                a.auth_keys.iter().any(|k| p.contains(k))
            };
            if !has_backup {
                fail("E_LAST_KEY");
            }
        }
        a.implicit_enabled = enabled;
        save_owner_auth(&a);
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"implicit_key_set\",\"data\":{{\"enabled\":{enabled}}}}}"
        ));
    }

    /// v1.7 Stage B (F4): enabling hybrid requires `signed_enabled`, at least one proven ML-DSA-65
    /// key, AND a proven classical path (either a proven classical auth key in `auth_keys`, or a
    /// signer-kind implicit key actively verified in this call via `Hybrid` / classical `owner_signed`).
    fn set_hybrid_auth(&mut self, enabled: bool, implicit_in_call: bool) {
        crate::close::assert_not_closing();
        if enabled {
            let a = owner_auth(&self.owner);
            if !a.signed_enabled {
                fail("E_SIGNED_DISABLED");
            }
            let p = proven();
            let classical_ok = has_active_classical(&a, &p, implicit_in_call);
            if !has_proven_pq(&a, &p) || !classical_ok {
                fail("E_LAST_KEY");
            }
        }
        save_hybrid_auth(enabled);
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"hybrid_auth_set\",\"data\":{{\"enabled\":{enabled}}}}}"
        ));
    }

    fn rotate_salt(&mut self) {
        crate::close::assert_not_closing();
        let mut a = owner_auth(&self.owner);
        a.salt = random_salt(a.salt);
        save_owner_auth(&a);
        env::log_str(
            "EVENT_JSON:{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"salt_rotated\",\"data\":{}}",
        );
    }

    /// v1.7 (WP4, X-05 / Q11; docs/money-flows/owner-call.md §2): one detached FunctionCall from this
    /// account, for the assets only a call no flow knows can move (an airdrop claim, a pad's credits,
    /// a Rhea inner deposit). It adds no power: the owner door already sends everything anywhere.
    /// Refused, all before any promise: this account, the factory, the verifier and `intents.near`
    /// (`E_BAD_OP`: `#[private]` methods, factory/intents accounts); a locked token or one a live route reserves (`E_Q_BUSY`, after
    /// the expired routes are closed); a method of 0 or > 256 bytes, args over 2,048 bytes or not
    /// JSON (`E_BAD_OP`); gas under 1 TGas or more than this receipt can pass on (`E_GAS`, so a
    /// signed call that can't fit reverts with its nonce unused); a deposit > 0 that leaves
    /// `liquid − owner_hold` under RESERVE (a call with no deposit is never refused for the balance).
    /// No callback, nothing marked in flight, no cap charged. Event `owner_call{receiver, method,
    /// deposit, gas, args_sha256}`.
    pub(crate) fn call_body(
        &mut self,
        receiver: AccountId,
        method: String,
        args: String,
        deposit: u128,
        gas: u64,
    ) {
        if receiver == env::current_account_id()
            || receiver == crate::upgrade::factory_id()
            || receiver == verifier()
            || receiver.as_str() == crate::intents::DEFAULT_INTENTS
        {
            fail("E_BAD_OP");
        }
        if method.is_empty()
            || method.len() > MAX_CALL_METHOD
            || args.len() > MAX_CALL_ARGS
            || serde_json::from_slice::<near_sdk::serde::de::IgnoredAny>(args.as_bytes()).is_err()
        {
            fail("E_BAD_OP");
        }
        crate::chain::assert_free(receiver.as_str());
        // WP0: the bounded sweep every door runs since WP2 (A-02). W20: on the gas beyond the call's and its overhead
        self.sweep(gas.saturating_add(OWNER_CALL_OVERHEAD));
        if crate::chain::intents_token_reserved(&receiver, &self.wrap) {
            fail("E_Q_BUSY");
        }
        if deposit > 0 {
            ok(check_reserve(liquid_balance().saturating_sub(self.owner_hold()), deposit));
        }
        let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
        if gas < TGAS || gas.saturating_add(OWNER_CALL_OVERHEAD) > left {
            fail("E_GAS");
        }
        let digest = oa::hex(&env::sha256_array(args.as_bytes()));
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"owner_call\",\"data\":{{\"receiver\":\"{receiver}\",\"method\":{},\"deposit\":\"{deposit}\",\"gas\":\"{gas}\",\"args_sha256\":\"{digest}\"}}}}",
            jstr(&method)
        ));
        Promise::new(receiver)
            .function_call(method, args.into_bytes(), NearToken::from_yoctonear(deposit), Gas::from_gas(gas))
            .detach();
    }

    /// True only for owners created through the signed path (home = the owner's intents.near
    /// balance); every NEAR-wallet owner keeps the native withdraw of 1.5.
    pub(crate) fn home_is_intents(&self) -> bool {
        owner_auth(&self.owner).intents_home
    }

    /// The `withdraw_home` op / `owner_withdraw_home`: no caps (an owner action).
    fn withdraw_home(&mut self, token: Option<AccountId>, amount: u128) {
        if self.home_is_intents() {
            self.send_home(token, amount);
        } else {
            self.send(token, amount, self.owner.clone(), true);
        }
    }

    /// Static gas `send_home` schedules (charged by the device path like `withdraw_to_owner`).
    pub(crate) fn home_gas(&self, token: &Option<AccountId>) -> u64 {
        let first = if token.is_none() { GAS_NEAR_DEPOSIT } else { GAS_FT_STORAGE };
        first + GAS_INTENTS_TRANSFER + GAS_CALLBACK + 3 * GAS_PER_ACTION
    }

    /// Spec §5.1: into intents.near for the owner id (`msg = owner`, intents' plain-id deposit
    /// form). Native NEAR is wrapped first (RESERVE kept); a non-wNEAR token registers the
    /// verifier first. `on_home_sent` reports; a refund stays here.
    pub(crate) fn send_home(&mut self, token: Option<AccountId>, amount: u128) {
        let me = env::current_account_id();
        if amount == 0 || token.as_ref() == Some(&me) {
            fail("E_BAD_OP");
        }
        // R2-05: no home send of a locked token (withdraw_home, rescue, withdraw_to_owner)
        if let Some(t) = &token {
            crate::chain::assert_free(t.as_str());
        }
        let v = verifier();
        let call = format!(
            "{{\"receiver_id\":\"{v}\",\"amount\":\"{amount}\",\"msg\":{}}}",
            jstr(self.owner.as_str())
        );
        let one = NearToken::from_yoctonear(1);
        let transfer = Gas::from_tgas(GAS_INTENTS_TRANSFER);
        let (last, name) = match token {
            None => {
                // F1 / INDEP-1: expired routes settle first (their fee leaves before the read). W20: on the gas
                // beyond what this send schedules (the wrap, the transfer, its callback) and GAS_OVERHEAD
                self.sweep((GAS_NEAR_DEPOSIT + GAS_INTENTS_TRANSFER + GAS_CALLBACK) * TGAS + GAS_OVERHEAD);
                ok(check_reserve(liquid_balance().saturating_sub(self.owner_hold()), amount));
                let b = env::promise_batch_create(&self.wrap);
                env::promise_batch_action_function_call_weight(
                    b,
                    "near_deposit",
                    b"{}",
                    NearToken::from_yoctonear(amount),
                    Gas::from_tgas(GAS_NEAR_DEPOSIT),
                    GasWeight(0),
                );
                env::promise_batch_action_function_call_weight(
                    b,
                    "ft_transfer_call",
                    call.as_bytes(),
                    one,
                    transfer,
                    GasWeight(0),
                );
                (b, "near".to_string())
            }
            Some(t) => {
                let need = if t == self.wrap { 1 } else { MAX_STORAGE_DEPOSIT + 1 };
                if need > 1 {
                    self.sweep(self.home_gas(&Some(t.clone())) * TGAS + GAS_OVERHEAD);
                } else {
                    self.sweep((GAS_INTENTS_TRANSFER + GAS_CALLBACK) * TGAS + GAS_OVERHEAD);
                }
                ok(check_reserve(liquid_balance().saturating_sub(self.owner_hold()), need));
                if t == self.wrap {
                    (
                        env::promise_create(t.clone(), "ft_transfer_call", call.as_bytes(), one, transfer),
                        t.to_string(),
                    )
                } else {
                    let reg = env::promise_create(
                        t.clone(),
                        "storage_deposit",
                        format!("{{\"account_id\":\"{v}\",\"registration_only\":true}}").as_bytes(),
                        NearToken::from_yoctonear(MAX_STORAGE_DEPOSIT),
                        Gas::from_tgas(GAS_FT_STORAGE),
                    );
                    (
                        env::promise_then(reg, t.clone(), "ft_transfer_call", call.as_bytes(), one, transfer),
                        t.to_string(),
                    )
                }
            }
        };
        env::promise_then(
            last,
            me,
            "on_home_sent",
            format!("{{\"token\":{},\"amount\":\"{amount}\"}}", jstr(&name)).as_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(GAS_CALLBACK),
        );
    }

    /// Spec §5.2: the signed quote's recipient must be the owner's own home. Returns the
    /// destination `check_quote` then enforces exactly (E_HOME_DEST otherwise).
    pub(crate) fn home_dest(&self, signed_quote: &str) -> intents::Dest {
        let a = owner_auth(&self.owner);
        let q = ok(intents::parse_quote(signed_quote));
        let owner = self.owner.as_str();
        let asset = intents::canon_asset(q.destination_asset);
        let ok_home = match (q.recipient_type, a.kind) {
            // only signed-path owners have a derived home; NEAR-wallet owners use the native
            // withdraw_to_owner or registered destinations, as in 1.5
            _ if !a.intents_home => false,
            (_, OwnerKind::Named) => false,
            ("INTENTS", _) => q.recipient == owner,
            // v1.7 (WP5 5d): on the account's effective home chains (plan §3.5 `home`)
            ("DESTINATION_CHAIN", OwnerKind::Secp256k1) => {
                q.recipient.to_ascii_lowercase() == owner
                    && is_evm_home_asset_in(asset, &crate::platform::home_chains())
            }
            ("DESTINATION_CHAIN", OwnerKind::Ed25519) if a.home == Home::Solana => {
                oa::unhex32(owner).map(|k| near_sdk::bs58::encode(k).into_string()).as_deref()
                    == Some(q.recipient)
                    && is_sol_home_asset(asset)
            }
            _ => false,
        };
        if !ok_home {
            fail("E_HOME_DEST");
        }
        intents::Dest {
            label: "home".into(),
            asset: q.destination_asset.into(),
            recipient: q.recipient.into(),
            recipient_type: q.recipient_type.into(),
            active_at_ns: U64(0),
        }
    }
}

/// What an allow-override's summary adds (review N5): the seq it answers and what it covers.
fn allow_wording(
    state: &crate::platform::controls::OverrideState,
    seq: &Option<U64>,
    covers: &str,
) -> String {
    match (state, seq) {
        (crate::platform::controls::OverrideState::Enabled, Some(s)) => format!(" seq {}{covers}", s.0),
        _ => String::new(),
    }
}

/// `all`, or the item names (a summary names what a veto or a lift covers).
fn items_summary(items: &Option<Vec<String>>, all: &Option<bool>) -> String {
    match (items, all) {
        (Some(v), _) => v.join(","),
        (None, Some(true)) => "all".into(),
        _ => String::new(),
    }
}

fn proven() -> Vec<AuthKey> {
    env::storage_read(K_PROVEN)
        .map(|b| near_sdk::borsh::from_slice(&b).unwrap_or_else(|_| fail("E_STATE")))
        .unwrap_or_default()
}

fn save_proven(p: &[AuthKey]) {
    if p.is_empty() {
        env::storage_remove(K_PROVEN);
    } else {
        env::storage_write(K_PROVEN, &near_sdk::borsh::to_vec(p).unwrap_or_else(|_| fail("E_STATE")));
    }
}

/// A summary's optional value: `None` leaves the setting as it is.
fn unchanged(v: Option<String>) -> String {
    v.unwrap_or_else(|| "unchanged".into())
}

/// `a,b,c` (a summary's list).
fn list<'a>(it: impl Iterator<Item = &'a str>) -> String {
    it.collect::<Vec<_>>().join(",")
}

fn auth_key_event(name: &str, pk: &AuthKey) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{{\"public_key\":\"{pk}\"}}}}"
    ));
}

/// 1Click EVM home assets (spec §5.2), from `/v0/tokens` (2026-10-01, fixture
/// `tests/fixtures/oneclick_tokens.json`): eth, base, arb, gnosis, bera, pol as
/// `nep141:<c>.omft.near` / `nep141:<c>-0x<40 hex>.om{ft,dep}.near`; bsc, pol, op, avax as HOT
/// `nep245:v2_1.omni.hot.tg:<id>_<b58>`; `1cs_v1:<chain>:{erc20,bep20}:0x<40 hex>`.
/// Fail closed: anything else is refused.
pub fn is_evm_home_asset(a: &str) -> bool {
    let all: Vec<String> = crate::platform::model::COMPILED_HOME.iter().map(|c| c.to_string()).collect();
    is_evm_home_asset_in(a, &all)
}

/// v1.7 (WP5 5d; plan §3.5 `home`): `is_evm_home_asset` on the chains `home` lists (the account's
/// effective home). Only the forms compiled here parse: a listed chain without one never matches.
pub fn is_evm_home_asset_in(a: &str, home: &[String]) -> bool {
    const OMFT: [&str; 6] = ["eth", "base", "arb", "gnosis", "bera", "pol"];
    // HOT chain ids and their home names: bsc, pol, op, avax
    const HOT: [(&str, &str); 4] = [("56", "bsc"), ("137", "pol"), ("10", "op"), ("43114", "avax")];
    const ONECS: [&str; 9] = ["eth", "base", "arb", "gnosis", "bera", "bsc", "pol", "op", "avax"];
    let on = |c: &str| home.iter().any(|h| h == c);
    if let Some(r) = a.strip_prefix("1cs_v1:") {
        let mut p = r.splitn(3, ':');
        let (c, std, addr) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
        return ONECS.contains(&c)
            && on(c)
            && matches!(std, "erc20" | "bep20")
            && addr
                .strip_prefix("0x")
                .is_some_and(|h| h.len() == 40 && h.bytes().all(|c| c.is_ascii_hexdigit()));
    }
    if let Some(r) = a.strip_prefix("nep141:") {
        return OMFT.iter().filter(|c| on(c)).any(|c| {
            r.strip_prefix(c).is_some_and(|x| {
                x == ".omft.near"
                    || x.strip_prefix("-0x")
                        .and_then(|y| y.strip_suffix(".omft.near").or_else(|| y.strip_suffix(".omdep.near")))
                        .is_some_and(|h| h.len() == 40 && h.bytes().all(|c| c.is_ascii_hexdigit()))
            })
        });
    }
    a.strip_prefix("nep245:v2_1.omni.hot.tg:")
        .and_then(|r| r.split_once('_'))
        .is_some_and(|(id, t)| HOT.iter().any(|(i, c)| *i == id && on(c)) && is_b58_token(t))
}

/// 1Click Solana home assets: `nep141:sol.omft.near`, `nep141:sol-<40 hex>.omft.near`,
/// `nep141:sol-0x<40 hex>.omdep.near`, `1cs_v1:sol:spl:<b58 mint>`.
pub fn is_sol_home_asset(a: &str) -> bool {
    let hex40 = |h: &str| h.len() == 40 && h.bytes().all(|c| c.is_ascii_hexdigit());
    if let Some(m) = a.strip_prefix("1cs_v1:sol:spl:") {
        return (32..=44).contains(&m.len()) && is_b58_token(m);
    }
    match a.strip_prefix("nep141:sol") {
        Some(".omft.near") => true,
        Some(r) => r.strip_prefix('-').is_some_and(|x| {
            x.strip_suffix(".omft.near").is_some_and(hex40)
                || x.strip_prefix("0x").and_then(|y| y.strip_suffix(".omdep.near")).is_some_and(hex40)
        }),
        None => false,
    }
}

fn is_b58_token(t: &str) -> bool {
    (1..=64).contains(&t.len())
        && t.bytes().all(|c| c.is_ascii_alphanumeric() && !matches!(c, b'0' | b'O' | b'I' | b'l'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::testing_env;

    const NEAR: u128 = 1_000_000_000_000_000_000_000_000;
    const T0: u64 = 1_800_000_000_000_000_000;
    const STORAGE_BYTES: u64 = 1_000;
    const LOCKED: u128 = STORAGE_BYTES as u128 * 10_000_000_000_000_000_000;

    fn a(s: &str) -> AccountId {
        s.parse().unwrap()
    }

    fn setup(owner: &str, pred: &str, deposit: u128, balance: u128) {
        testing_env!(VMContextBuilder::new()
            .current_account_id(a("0123456789abcdef.tt.near"))
            .predecessor_account_id(a(pred))
            .signer_account_id(a(pred))
            .attached_deposit(NearToken::from_yoctonear(deposit))
            .account_balance(NearToken::from_yoctonear(balance))
            .block_timestamp(T0)
            .storage_usage(STORAGE_BYTES)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        let _ = owner;
    }

    fn signed_home_account(owner: &str) -> TradingAccount {
        setup(owner, "tt.near", 0, 10 * NEAR);
        near_sdk::mock::with_mocked_blockchain(|b| {
            b.take_storage();
        });
        setup(owner, "tt.near", 0, 10 * NEAR);
        TradingAccount::init(
            a(owner),
            FeeConfig { fee_bps: 100, fee_recipient: a("fees.near") },
            Caps { max_trade_yocto: U128(2 * NEAR), daily_cap_yocto: U128(5 * NEAR) },
            vec![Dex { id: a("v2.ref-finance.near"), kind: DexKind::RheaClassic }],
            a("wrap.near"),
            None,
            Some(OwnerAuthInit { kind: OwnerKind::Ed25519, home: Home::Near }),
            None,
        )
    }

    fn panic_code<F: FnOnce() + std::panic::UnwindSafe>(f: F) -> String {
        let e = std::panic::catch_unwind(f).expect_err("expected panic");
        let m = e
            .downcast_ref::<String>()
            .cloned()
            .or(e.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        match m.split_once("panic_msg: \"") {
            Some((_, rest)) => rest.split('"').next().unwrap_or_default().to_string(),
            None => m,
        }
    }

    #[test]
    fn unr_d_03_send_home_enforces_reserve_and_hold() {
        let owner = "11".repeat(32);
        let mut c = signed_home_account(&owner);
        crate::chain::escrow_add(NEAR);
        let hold = c.owner_hold();
        assert!(hold > NEAR, "signed_home_account must hold escrow + signed-state reserve");

        // `VMContextBuilder::account_balance` adds the 1 yocto `attached_deposit`, so balance = X - 1
        // gives `env::account_balance() == X` during the call (matching v170_owner.rs:714).
        // 1. wrap.near needs 1 yocto above RESERVE + owner_hold
        setup(&owner, &owner, 1, LOCKED + hold + RESERVE - 1);
        let err_wrap = panic_code(std::panic::AssertUnwindSafe(|| {
            c.owner_withdraw_home(Some(a("wrap.near")), U128(5));
        }));
        assert_eq!(err_wrap, "E_RESERVE");
        setup(&owner, &owner, 1, LOCKED + hold + RESERVE);
        c.owner_withdraw_home(Some(a("wrap.near")), U128(5));

        // 2. Non-wrap FT needs MAX_STORAGE_DEPOSIT + 1 above RESERVE + owner_hold
        setup(&owner, &owner, 1, LOCKED + hold + RESERVE + MAX_STORAGE_DEPOSIT - 1);
        let err_ft = panic_code(std::panic::AssertUnwindSafe(|| {
            c.owner_withdraw_home(Some(a("meme.near")), U128(5));
        }));
        assert_eq!(err_ft, "E_RESERVE");
        setup(&owner, &owner, 1, LOCKED + hold + RESERVE + MAX_STORAGE_DEPOSIT);
        c.owner_withdraw_home(Some(a("meme.near")), U128(5));
    }
}
