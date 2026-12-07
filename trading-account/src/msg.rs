//! Swap-message parsers for the allowlisted DEXes. Pure functions, no env access.
//!
//! Every parser is strict: unknown fields are rejected (`deny_unknown_fields`) so a
//! field we do not understand (e.g. a future output-recipient field) can never slip
//! through. Each returns the guaranteed minimum output of the final token.
use crate::json::{self, Obj};
use near_sdk::AccountId;

pub const E_BAD_MSG: &str = "E_BAD_MSG";
pub const MAX_SWAP_MSG: usize = 2_048;
pub const MAX_ROUTE_HOPS: usize = 8;
pub const MAX_ADAPTER_ROUTE: usize = 512;
pub const E_RECIPIENT: &str = "E_RECIPIENT";
pub const E_MIN_OUT: &str = "E_MIN_OUT";
/// v1.2.1: a DEX referral/referrer other than the platform's (a referrer sets its own fee).
pub const E_REFERRER: &str = "E_REFERRER";
/// v1.7 (WP1, A-11 / UNR-C-16, P-03 / C1-I4): a raw swap whose actions on its input don't spend
/// what `Spend` allows (order fires, Chain legs, continuation swaps: exactly the transfer; a device
/// `execute`: at most the transfer), or that sweeps a Plach balance (`EntireBalanceIn`).
pub const E_EXACT_SPEND: &str = "E_EXACT_SPEND";
/// v1.7 (WP1, A-01 / UNR-C-01): a raw `FtTransferCall` to a venue other than Rhea classic, Rhea DCL
/// or Plach. Curve venues trade only through the typed `CurveBuy` / `CurveSell` (their plans
/// register the output first); no client sends the raw form (packages/trade ops.ts router kinds,
/// apps/signer policy.ts `plainLeg` and its test venues.test.ts "a raw FtTransferCall can't reach a
/// curve"), so the rule holds on every path: device `execute`, order fires, Chain legs, continuations.
pub const E_RAW_TRANSFER: &str = "E_RAW_TRANSFER";

#[near_sdk::near(serializers = [borsh, json])]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DexKind {
    RheaClassic,
    RheaDcl,
    Plach,
    /// v1.5: Shards launchpad tokens. The entry's `id` is the Shards FACTORY
    /// (`factory.shardsmarket.near`); the venue is any token `<label>.<id>` (one label, no dot),
    /// which trades against itself (curve, then in-token AMM). The factory id itself is never a
    /// venue. See `shards_token_of`.
    ShardsToken,
    /// v1.6: Aidols-codebase factory (exact id; curve in the factory). venues/aidols.rs
    AidolsCurve(crate::venues::AidolsPad),
    /// v1.6: factory-held curve (exact id), per-pad interface. venues/factory.rs
    FactoryCurve(crate::venues::FactoryPad),
    /// v1.6: token-held curve; the id is the FACTORY, the venue any `<label>.<id>` (as
    /// ShardsToken). venues/token.rs
    TokenCurve(crate::venues::TokenPad),
    /// v1.6: Kelytra internal-balance exchange (exact id). venues/kelytra.rs
    Kelytra,
    /// v1.7 (queue-contract): off-chain route adapter envelope (`{token_out, min_out, recipient, skip_unwrap_near?, referrer?, route}`).
    /// Appended last so existing Borsh tags 0..=7 stay intact.
    Adapter,
}

/// v1.5: `token` is `<label>.<factory>` with exactly one non-empty label (a Shards token account
/// can only be created by the Shards factory account; a deeper name could be created by a token).
pub fn shards_token_of(factory: &AccountId, token: &AccountId) -> bool {
    token
        .as_str()
        .strip_suffix(factory.as_str())
        .and_then(|l| l.strip_suffix('.'))
        .is_some_and(|l| !l.is_empty() && !l.contains('.'))
}

#[derive(PartialEq, Eq, Debug)]
pub struct Swap {
    /// Final output token is NEAR (wNEAR or native NEAR).
    pub out_is_near: bool,
    /// Guaranteed minimum amount of the final output token.
    pub min_out: u128,
    /// v1.3: final output token contract ("nep141:" stripped; native NEAR = the wrap id).
    pub out: String,
}

pub struct Ctx<'a> {
    pub self_id: &'a AccountId,
    pub wrap: &'a AccountId,
    /// The token contract `ft_transfer_call` is sent to (the swap input).
    pub token_in: &'a AccountId,
    /// v1.2.1: the only referrer/referral_id a msg may name (the platform fee recipient).
    pub referrer: &'a AccountId,
}

fn check_referrer(r: &Option<AccountId>, allowed: &AccountId) -> Result<(), &'static str> {
    match r {
        Some(x) if x != allowed => Err(E_REFERRER),
        _ => Ok(()),
    }
}

pub fn parse(kind: DexKind, msg: &str, ctx: &Ctx) -> Result<Swap, &'static str> {
    if msg.len() > MAX_SWAP_MSG {
        return Err(E_BAD_MSG);
    }
    let swap = match kind {
        DexKind::RheaClassic => rhea(msg, ctx)?,
        DexKind::RheaDcl => dcl(msg, ctx)?,
        DexKind::Plach => {
            plach(msg, ctx.self_id, ctx.wrap, &["nep141:", ctx.token_in.as_str()].concat(), ctx.referrer)?
        }
        // v1.5: Shards trades are typed ops whose msg the contract builds; no raw msg is accepted
        DexKind::ShardsToken => return Err(E_BAD_MSG),
        // v1.6: curve venues parse through msg_venues::parse (needs the receiver); never here
        DexKind::AidolsCurve(_) | DexKind::FactoryCurve(_) | DexKind::TokenCurve(_) | DexKind::Kelytra => {
            return Err(E_BAD_MSG)
        }
        DexKind::Adapter => adapter(msg, ctx)?,
    };
    nonzero(swap)
}

/// Plach buy paid in native NEAR (`deposit_near{operations: msg}`), input asset "near".
pub fn parse_plach_near(
    msg: &str,
    self_id: &AccountId,
    wrap: &AccountId,
    referrer: &AccountId,
) -> Result<Swap, &'static str> {
    if msg.len() > MAX_SWAP_MSG {
        return Err(E_BAD_MSG);
    }
    // Buying NEAR with NEAR is rejected as a cycle.
    nonzero(plach(msg, self_id, wrap, "near", referrer)?)
}

/// v1.6.1 (fee hop): the swap pays its NEAR output to this account in wNEAR, before the settle, so
/// a sell's fee may be unwrapped from that output. Only when the msg says so: Rhea classic / DCL
/// with `skip_unwrap_near: true`, Plach when the final asset is wNEAR. Anything else (a native
/// payout, or a payout this can't tell) is false, and the fee is never unwrapped for it.
/// (`from_slice`, as the parsers below: one deserializer per msg type in the wasm.)
pub fn pays_wnear(kind: DexKind, msg: &str, wrap: &AccountId) -> bool {
    match kind {
        DexKind::RheaClassic => parse_rhea(msg).is_ok_and(|m| m.skip_unwrap_near == Some(true)),
        DexKind::RheaDcl => parse_dcl(msg).is_ok_and(|s| s.skip_unwrap_near == Some(true)),
        DexKind::Plach => parse_plach(msg).is_ok_and(|m| {
            let fin = m.operations.iter().rev().find_map(|op| match op {
                PlachOp::SwapSimple { asset_out, .. } => Some(asset_out),
                _ => None,
            });
            fin.and_then(|a| a.strip_prefix("nep141:")) == Some(wrap.as_str())
        }),
        DexKind::Adapter => {
            parse_adapter(msg).is_ok_and(|a| &a.token_out == wrap && a.skip_unwrap_near == Some(true))
        }
        _ => false,
    }
}

fn nonzero(swap: Swap) -> Result<Swap, &'static str> {
    if swap.min_out == 0 {
        return Err(E_MIN_OUT);
    }
    Ok(swap)
}

// ---------- Rhea classic (v2.ref-finance.near) ----------

struct RheaMsg {
    actions: Vec<RheaAction>,
    referral_id: Option<AccountId>,
    skip_unwrap_near: Option<bool>,
    swap_out_recipient: Option<AccountId>,
}

struct RheaAction {
    pool_id: u64,
    token_in: AccountId,
    token_out: AccountId,
    amount_in: Option<u128>,
    amount_out: Option<u128>,
    min_amount_out: u128,
}

#[inline(never)]
fn parse_rhea(msg: &str) -> Result<RheaMsg, &'static str> {
    let o = Obj::open(
        msg.as_bytes(),
        Some(&[
            "actions",
            "force",
            "referral_id",
            "skip_unwrap_near",
            "skip_degen_price_sync",
            "swap_out_recipient",
        ]),
    )
    .ok_or(E_BAD_MSG)?;
    let _ = o.opt_u8("force").ok_or(E_BAD_MSG)?;
    let referral_id = o.opt_account("referral_id").ok_or(E_BAD_MSG)?;
    let skip_unwrap_near = o.opt_bool("skip_unwrap_near").ok_or(E_BAD_MSG)?;
    let _ = o.opt_bool("skip_degen_price_sync").ok_or(E_BAD_MSG)?;
    let swap_out_recipient = o.opt_account("swap_out_recipient").ok_or(E_BAD_MSG)?;
    let raw_actions = json::array_items(o.raw("actions").ok_or(E_BAD_MSG)?).ok_or(E_BAD_MSG)?;
    let mut actions = Vec::with_capacity(raw_actions.len());
    for item in raw_actions {
        let a = Obj::open(
            item,
            Some(&["pool_id", "token_in", "token_out", "amount_in", "amount_out", "min_amount_out"]),
        )
        .ok_or(E_BAD_MSG)?;
        actions.push(RheaAction {
            pool_id: a.req_u64("pool_id").ok_or(E_BAD_MSG)?,
            token_in: a.req_account("token_in").ok_or(E_BAD_MSG)?,
            token_out: a.req_account("token_out").ok_or(E_BAD_MSG)?,
            amount_in: a.opt_u128("amount_in").ok_or(E_BAD_MSG)?,
            amount_out: a.opt_u128("amount_out").ok_or(E_BAD_MSG)?,
            min_amount_out: a.req_u128("min_amount_out").ok_or(E_BAD_MSG)?,
        });
    }
    Ok(RheaMsg { actions, referral_id, skip_unwrap_near, swap_out_recipient })
}

fn rhea(msg: &str, ctx: &Ctx) -> Result<Swap, &'static str> {
    let m = parse_rhea(msg)?;
    check_referrer(&m.referral_id, ctx.referrer)?;
    if let Some(r) = &m.swap_out_recipient {
        if r != ctx.self_id {
            return Err(E_RECIPIENT);
        }
    }
    let last = m.actions.last().ok_or(E_BAD_MSG)?;
    let fin = &last.token_out;
    let mut min_out: u128 = 0;
    for a in &m.actions {
        // amount_out is only accepted as the router's placeholder "0" (swap-by-output
        // actions are not supported).
        if a.amount_out.is_some_and(|x| x != 0) {
            return Err(E_BAD_MSG);
        }
        // Final token consumed again later would make the sum below meaningless.
        if &a.token_in == fin {
            return Err(E_BAD_MSG);
        }
        if &a.token_out == fin {
            min_out = min_out.checked_add(a.min_amount_out).ok_or(E_BAD_MSG)?;
        }
    }
    if fin == ctx.token_in {
        return Err(E_BAD_MSG);
    }
    Ok(Swap { out_is_near: fin == ctx.wrap, min_out, out: fin.to_string() })
}

// ---------- Adapter (v1.7 queue-contract) ----------

struct AdapterMsg {
    token_out: AccountId,
    min_out: u128,
    recipient: AccountId,
    skip_unwrap_near: Option<bool>,
    referrer: Option<AccountId>,
    route: String,
}

#[inline(never)]
fn parse_adapter(msg: &str) -> Result<AdapterMsg, &'static str> {
    if msg.len() > MAX_SWAP_MSG {
        return Err(E_BAD_MSG);
    }
    let o = Obj::open(
        msg.as_bytes(),
        Some(&["token_out", "min_out", "recipient", "skip_unwrap_near", "referrer", "route"]),
    )
    .ok_or(E_BAD_MSG)?;
    let route = o.req_str("route").ok_or(E_BAD_MSG)?;
    if route.len() > MAX_ADAPTER_ROUTE {
        return Err(E_BAD_MSG);
    }
    Ok(AdapterMsg {
        token_out: o.req_account("token_out").ok_or(E_BAD_MSG)?,
        min_out: o.req_u128("min_out").ok_or(E_BAD_MSG)?,
        recipient: o.req_account("recipient").ok_or(E_BAD_MSG)?,
        skip_unwrap_near: o.opt_bool("skip_unwrap_near").ok_or(E_BAD_MSG)?,
        referrer: o.opt_account("referrer").ok_or(E_BAD_MSG)?,
        route,
    })
}

fn adapter(msg: &str, ctx: &Ctx) -> Result<Swap, &'static str> {
    let a = parse_adapter(msg)?;
    check_referrer(&a.referrer, ctx.referrer)?;
    if &a.recipient != ctx.self_id {
        return Err(E_RECIPIENT);
    }
    if &a.token_out == ctx.token_in || &a.token_out == ctx.self_id {
        return Err(E_BAD_MSG);
    }
    Ok(Swap { out_is_near: &a.token_out == ctx.wrap, min_out: a.min_out, out: a.token_out.to_string() })
}

/// Extracts `(token_out, route)` from an Adapter swap envelope for co-signature binding.
pub fn adapter_info(msg: &str) -> Result<(AccountId, String), &'static str> {
    let a = parse_adapter(msg)?;
    Ok((a.token_out, a.route))
}

// ---------- Rhea DCL (dclv2.ref-labs.near) ----------

struct DclSwap {
    pool_ids: Vec<String>,
    output_token: AccountId,
    min_output_amount: u128,
    skip_unwrap_near: Option<bool>,
    referral_id: Option<AccountId>,
}

#[inline(never)]
fn parse_dcl(msg: &str) -> Result<DclSwap, &'static str> {
    let outer = Obj::open(msg.as_bytes(), Some(&["Swap"])).ok_or(E_BAD_MSG)?;
    let body = outer.raw("Swap").ok_or(E_BAD_MSG)?;
    let o = Obj::open(
        body,
        Some(&[
            "pool_ids",
            "output_token",
            "min_output_amount",
            "skip_unwrap_near",
            "referral_id",
            "client_id",
        ]),
    )
    .ok_or(E_BAD_MSG)?;
    let _ = o.opt_str("client_id").ok_or(E_BAD_MSG)?;
    Ok(DclSwap {
        pool_ids: o.req_vec_str("pool_ids").ok_or(E_BAD_MSG)?,
        output_token: o.req_account("output_token").ok_or(E_BAD_MSG)?,
        min_output_amount: o.req_u128("min_output_amount").ok_or(E_BAD_MSG)?,
        skip_unwrap_near: o.opt_bool("skip_unwrap_near").ok_or(E_BAD_MSG)?,
        referral_id: o.opt_account("referral_id").ok_or(E_BAD_MSG)?,
    })
}

fn dcl(msg: &str, ctx: &Ctx) -> Result<Swap, &'static str> {
    let s = parse_dcl(msg)?;
    check_referrer(&s.referral_id, ctx.referrer)?;
    if s.pool_ids.is_empty()
        || s.pool_ids.len() > MAX_ROUTE_HOPS
        || &s.output_token == ctx.token_in
        || !dcl_path(&s.pool_ids, ctx.token_in.as_str(), s.output_token.as_str())
    {
        return Err(E_BAD_MSG);
    }
    Ok(Swap {
        out_is_near: &s.output_token == ctx.wrap,
        min_out: s.min_output_amount,
        out: s.output_token.to_string(),
    })
}

/// v1.7 (C70-42 L3): the DCL path walked from `input` as the venue walks it: each pool (`"<token>|<token>|<fee>"`)
/// holds the token the path holds so far and passes on its other one, and the walk ends on `output`. So the first pool
/// holds the input, each pool shares a token with the next and the last pool holds the output. The one path check:
/// rule 9 re-parses a route's DCL leg through this parser.
fn dcl_path<'a>(pool_ids: &'a [String], input: &'a str, output: &str) -> bool {
    let mut cur = input;
    for p in pool_ids {
        if p.len() > 144 {
            return false;
        }
        let mut it = p.split('|');
        let (Some(x), Some(y), Some(fee)) = (it.next(), it.next(), it.next()) else {
            return false;
        };
        if it.next().is_some() || x.is_empty() || y.is_empty() || fee.is_empty() || fee.len() > 16 {
            return false;
        }
        cur = if cur == x {
            y
        } else if cur == y {
            x
        } else {
            return false;
        };
    }
    cur == output
}

// ---------- Plach (dex.intear.near) ----------

struct PlachMsg {
    operations: Vec<PlachOp>,
    referrer: Option<AccountId>,
}

enum PlachOp {
    SwapSimple {
        dex_id: String,
        message: String,
        asset_in: String,
        asset_out: String,
        amount: PlachSwapAmount,
        constraint: Option<u128>,
    },
    Withdraw {
        asset_id: String,
        amount: PlachWithdrawAmount,
        to: Option<AccountId>,
        rescue_address: Option<AccountId>,
    },
}

enum PlachSwapAmount {
    ExactIn(u128),
    ExactOut(u128),
    OutputOfLastIn,
    EntireBalanceIn,
}

enum PlachWithdrawAmount {
    Full { at_least: Option<u128> },
    Exact(u128),
    PreviousSwapOutput,
}

#[inline(never)]
fn parse_plach(msg: &str) -> Result<PlachMsg, &'static str> {
    let o = Obj::open(msg.as_bytes(), Some(&["operations", "referrer"])).ok_or(E_BAD_MSG)?;
    let referrer = o.opt_account("referrer").ok_or(E_BAD_MSG)?;
    let raw_ops = json::array_items(o.raw("operations").ok_or(E_BAD_MSG)?).ok_or(E_BAD_MSG)?;
    let mut operations = Vec::with_capacity(raw_ops.len());
    for item in raw_ops {
        let op = Obj::open(item, Some(&["SwapSimple", "Withdraw"])).ok_or(E_BAD_MSG)?;
        match op.0.as_slice() {
            [(tag, body)] if tag == "SwapSimple" => {
                let s = Obj::open(
                    body,
                    Some(&["dex_id", "message", "asset_in", "asset_out", "amount", "constraint"]),
                )
                .ok_or(E_BAD_MSG)?;
                let ab = json::trim(s.raw("amount").ok_or(E_BAD_MSG)?);
                let amount = if ab.starts_with(b"\"") {
                    match json::de_str(ab).as_deref() {
                        Some("OutputOfLastIn") => PlachSwapAmount::OutputOfLastIn,
                        Some("EntireBalanceIn") => PlachSwapAmount::EntireBalanceIn,
                        _ => return Err(E_BAD_MSG),
                    }
                } else {
                    let ao = Obj::open(ab, Some(&["Amount"])).ok_or(E_BAD_MSG)?;
                    let eb = ao.raw("Amount").ok_or(E_BAD_MSG)?;
                    let eo = Obj::open(eb, Some(&["ExactIn", "ExactOut"])).ok_or(E_BAD_MSG)?;
                    match eo.0.as_slice() {
                        [(k, v)] if k == "ExactIn" => {
                            PlachSwapAmount::ExactIn(json::de_u128(v).ok_or(E_BAD_MSG)?)
                        }
                        [(k, v)] if k == "ExactOut" => {
                            PlachSwapAmount::ExactOut(json::de_u128(v).ok_or(E_BAD_MSG)?)
                        }
                        _ => return Err(E_BAD_MSG),
                    }
                };
                operations.push(PlachOp::SwapSimple {
                    dex_id: s.req_str("dex_id").ok_or(E_BAD_MSG)?,
                    message: s.req_str("message").ok_or(E_BAD_MSG)?,
                    asset_in: s.req_str("asset_in").ok_or(E_BAD_MSG)?,
                    asset_out: s.req_str("asset_out").ok_or(E_BAD_MSG)?,
                    amount,
                    constraint: s.opt_u128("constraint").ok_or(E_BAD_MSG)?,
                });
            }
            [(tag, body)] if tag == "Withdraw" => {
                let w = Obj::open(body, Some(&["asset_id", "amount", "to", "rescue_address"]))
                    .ok_or(E_BAD_MSG)?;
                let ab = json::trim(w.raw("amount").ok_or(E_BAD_MSG)?);
                let amount = if ab.starts_with(b"\"") {
                    if json::de_str(ab).as_deref() == Some("PreviousSwapOutput") {
                        PlachWithdrawAmount::PreviousSwapOutput
                    } else {
                        return Err(E_BAD_MSG);
                    }
                } else {
                    let wo = Obj::open(ab, Some(&["Full", "Exact"])).ok_or(E_BAD_MSG)?;
                    match wo.0.as_slice() {
                        [(k, v)] if k == "Full" => {
                            let fo = Obj::open(v, Some(&["at_least"])).ok_or(E_BAD_MSG)?;
                            PlachWithdrawAmount::Full { at_least: fo.opt_u128("at_least").ok_or(E_BAD_MSG)? }
                        }
                        [(k, v)] if k == "Exact" => {
                            PlachWithdrawAmount::Exact(json::de_u128(v).ok_or(E_BAD_MSG)?)
                        }
                        _ => return Err(E_BAD_MSG),
                    }
                };
                operations.push(PlachOp::Withdraw {
                    asset_id: w.req_str("asset_id").ok_or(E_BAD_MSG)?,
                    amount,
                    to: w.opt_account("to").ok_or(E_BAD_MSG)?,
                    rescue_address: w.opt_account("rescue_address").ok_or(E_BAD_MSG)?,
                });
            }
            _ => return Err(E_BAD_MSG),
        }
    }
    Ok(PlachMsg { operations, referrer })
}

/// v1.7 (WP5 5d; WP6 P-02 adds the message): every `SwapSimple` of a Plach msg as
/// `(dex_id, message)` (the Plach program and its swap message), in order; empty for a msg that
/// isn't one (the dispatch parsed it already).
pub fn plach_swaps(msg: &str) -> Vec<(String, String)> {
    parse_plach(msg)
        .map(|m| {
            m.operations
                .into_iter()
                .filter_map(|op| match op {
                    PlachOp::SwapSimple { dex_id, message, .. } => Some((dex_id, message)),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// v1.7 (WP6, P-02): the pool an `xyk` program's swap names. Its `message` is the standard padded
/// base64 of a borsh `u32` (little-endian, exactly 4 bytes: 8 characters ending in `==`), in the
/// canonical form (the sixth digit's 4 unused low bits zero), as the router and Intear's own
/// swaps send it (mainnet `dex_event` of slimedragon.near/xyk: `"message":"0AAAAA=="` for pool
/// 208, packages/router/fixtures/plach/step0.json). None for any other form.
pub fn xyk_pool(message: &str) -> Option<u32> {
    let b = message.as_bytes();
    if b.len() != 8 || &b[6..] != b"==" {
        return None;
    }
    let mut acc: u64 = 0;
    for &c in &b[..6] {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u64::from(v);
    }
    // 36 bits: the 4 bytes, then 4 padding bits that a canonical encoding leaves at zero
    if acc & 0xF != 0 {
        return None;
    }
    Some(u32::from_le_bytes(((acc >> 4) as u32).to_be_bytes()))
}

/// v1.7 (WP6, P-02): a program's swap message matches the program's message kind (a code enum:
/// the kind is the program id's last `/` segment). `xyk`: one pool below `u32::MAX` (which Plach
/// reads as "the last pool created", never a pinned pool). Any kind this code doesn't know: no
/// message passes (fail closed; a new kind needs code).
pub fn program_message_ok(program: &str, message: &str) -> bool {
    match program.rsplit_once('/').map(|(_, k)| k) {
        Some("xyk") => xyk_pool(message).is_some_and(|p| p != u32::MAX),
        _ => false,
    }
}

fn plach(
    msg: &str,
    self_id: &AccountId,
    wrap: &AccountId,
    input: &str,
    referrer: &AccountId,
) -> Result<Swap, &'static str> {
    let m = parse_plach(msg)?;
    check_referrer(&m.referrer, referrer)?;
    // Final asset = output of the last swap.
    let fin = m
        .operations
        .iter()
        .rev()
        .find_map(|op| match op {
            PlachOp::SwapSimple { asset_out, .. } => Some(asset_out.as_str()),
            _ => None,
        })
        .ok_or(E_BAD_MSG)?;
    if fin == input {
        return Err(E_BAD_MSG);
    }
    let mut swap_min: u128 = 0;
    // Some(Ok(x)) = Exact(x); Some(Err(a)) = Full{at_least: a}.
    let mut withdraw: Option<Result<u128, u128>> = None;
    // A1-F3: the output Withdraw must come AFTER the last swap producing the final asset
    // (Plach executes operations in order; an earlier Withdraw can't deliver the new output).
    let last_fin_swap = m
        .operations
        .iter()
        .rposition(|op| matches!(op, PlachOp::SwapSimple { asset_out, .. } if asset_out == fin));
    for (i, op) in m.operations.iter().enumerate() {
        match op {
            PlachOp::SwapSimple { asset_in, asset_out, amount, constraint, .. } => {
                if asset_in == fin {
                    return Err(E_BAD_MSG);
                }
                if asset_out == fin {
                    let g = match amount {
                        PlachSwapAmount::ExactOut(x) => *x,
                        _ => constraint.unwrap_or(0),
                    };
                    swap_min = swap_min.checked_add(g).ok_or(E_BAD_MSG)?;
                }
            }
            PlachOp::Withdraw { asset_id, amount, to, rescue_address } => {
                for r in [to, rescue_address].into_iter().flatten() {
                    if r != self_id {
                        return Err(E_RECIPIENT);
                    }
                }
                if asset_id == fin {
                    if withdraw.is_some() || last_fin_swap.is_some_and(|l| i < l) {
                        return Err(E_BAD_MSG);
                    }
                    withdraw = Some(match amount {
                        PlachWithdrawAmount::Full { at_least } => Err(at_least.unwrap_or(0)),
                        PlachWithdrawAmount::Exact(x) => Ok(*x),
                        PlachWithdrawAmount::PreviousSwapOutput => return Err(E_BAD_MSG),
                    });
                }
            }
        }
    }
    // Output must actually be withdrawn to us, not left as an inner DEX balance.
    // Exact(x) delivers exactly x; Full delivers the whole balance (>= both bounds).
    let min_out = match withdraw.ok_or(E_BAD_MSG)? {
        Ok(x) => x,
        Err(at_least) => at_least.max(swap_min),
    };
    let wrap_asset = ["nep141:", wrap.as_str()].concat();
    let out_is_near = fin == "near" || fin == wrap_asset;
    let out =
        if out_is_near { wrap.to_string() } else { fin.strip_prefix("nep141:").unwrap_or(fin).to_string() };
    Ok(Swap { out_is_near, min_out, out })
}

// ---------- v1.7 (WP1): the hops of a raw swap, and what it spends of its input ----------

/// How much of its input a raw swap message may spend (A-11 / UNR-C-16, P-03 / C1-I4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Spend {
    /// Order fires, Chain leg 1 and continuation swaps: exactly the transfer.
    Exact(u128),
    /// A device `execute`: at most the transfer (taxed gross/net sells, rounding).
    AtMost(u128),
    /// A Chain leg 2: its amount is the measured Q, so the message fixes none (one input action).
    Measured,
}

/// One Rhea classic action, as the path binding (plan §5.15) and the spend rule read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RheaHop {
    pub pool_id: u64,
    pub token_in: AccountId,
    pub token_out: AccountId,
    pub amount_in: Option<u128>,
}

/// The actions of a Rhea classic message, in order (the message is parsed strictly, as `parse`).
pub fn rhea_hops(msg: &str) -> Result<Vec<RheaHop>, &'static str> {
    let m = parse_rhea(msg)?;
    Ok(m.actions
        .into_iter()
        .map(|a| RheaHop {
            pool_id: a.pool_id,
            token_in: a.token_in,
            token_out: a.token_out,
            amount_in: a.amount_in,
        })
        .collect())
}

/// The pool ids of a Rhea DCL `Swap` message, in order.
pub fn dcl_pools(msg: &str) -> Result<Vec<String>, &'static str> {
    Ok(parse_dcl(msg)?.pool_ids)
}

/// One Plach `SwapSimple`, as the path binding reads it: (program `dex_id`, `message`, asset in,
/// asset out).
pub type PlachHop = (String, String, String, String);

/// The `SwapSimple` operations of a Plach message, in order.
pub fn plach_hops(msg: &str) -> Result<Vec<PlachHop>, &'static str> {
    let m = parse_plach(msg)?;
    Ok(m.operations
        .into_iter()
        .filter_map(|op| match op {
            PlachOp::SwapSimple { dex_id, message, asset_in, asset_out, .. } => {
                Some((dex_id, message, asset_in, asset_out))
            }
            _ => None,
        })
        .collect())
}

/// A-11 / P-03: what a raw swap spends of its `input` (a Rhea token id; a Plach asset id,
/// `nep141:<token>` or `near`), under `s`. Returns the fee base of a NEAR-paid buy: the amount the
/// actions on the input fix (the transfer when one action takes it all). Rhea classic: the actions
/// on the input token are one action with no `amount_in` (it takes the whole transfer), or all fix
/// their `amount_in` and those add up to the transfer (`Exact`) or to no more (`AtMost`). DCL swaps
/// the whole transfer. Plach: `EntireBalanceIn` is refused anywhere (it sweeps more than the
/// transfer); the swaps on the input are `ExactIn` and add up to the transfer (`Exact`), or the
/// `ExactIn` ones to no more (`AtMost`, where another form on the input makes the base the transfer).
/// A message that spends none of its input is refused. `Measured` (a Chain leg 2): one action on
/// the input, fixing no amount.
pub fn spend(kind: DexKind, msg: &str, input: &str, s: Spend) -> Result<u128, &'static str> {
    let sum = |v: &[u128]| v.iter().try_fold(0u128, |a, x| a.checked_add(*x)).ok_or(E_EXACT_SPEND);
    let fits = |total: u128| match s {
        Spend::Exact(a) if total == a => Ok(total),
        Spend::AtMost(a) if total <= a => Ok(total),
        _ => Err(E_EXACT_SPEND),
    };
    match kind {
        DexKind::RheaClassic => {
            let ins: Vec<Option<u128>> = rhea_hops(msg)?
                .into_iter()
                .filter(|h| h.token_in.as_str() == input)
                .map(|h| h.amount_in)
                .collect();
            match (s, ins.as_slice()) {
                (_, []) => Err(E_EXACT_SPEND),
                (Spend::Measured, [None]) => Ok(0),
                (Spend::Measured, _) => Err(E_EXACT_SPEND),
                (Spend::Exact(a) | Spend::AtMost(a), [None]) => Ok(a),
                _ if ins.iter().any(Option::is_none) => Err(E_EXACT_SPEND),
                _ => fits(sum(&ins.into_iter().flatten().collect::<Vec<_>>())?),
            }
        }
        DexKind::RheaDcl | DexKind::Adapter => match s {
            Spend::Exact(a) | Spend::AtMost(a) => Ok(a),
            Spend::Measured => Ok(0),
        },
        DexKind::Plach => {
            let m = parse_plach(msg)?;
            let mut exact: Vec<u128> = vec![];
            let mut other = false;
            for op in m.operations.iter() {
                if let PlachOp::SwapSimple { asset_in, amount, .. } = op {
                    match amount {
                        PlachSwapAmount::EntireBalanceIn => return Err(E_EXACT_SPEND),
                        PlachSwapAmount::ExactIn(x) if asset_in == input => exact.push(*x),
                        _ if asset_in == input => other = true,
                        _ => {}
                    }
                }
            }
            match s {
                _ if exact.is_empty() && !other => Err(E_EXACT_SPEND),
                Spend::Exact(_) if other => Err(E_EXACT_SPEND),
                Spend::AtMost(a) if other => fits(sum(&exact)?).map(|_| a),
                Spend::Measured => Err(E_EXACT_SPEND),
                _ => fits(sum(&exact)?),
            }
        }
        _ => Err(E_BAD_MSG),
    }
}
