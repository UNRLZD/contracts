//! Raw-key storage of routes, the per-Q lock, the fee escrow and a Chain order's legs (routing
//! C.2.3, C.3). Nothing here is in `STATE`: pre-1.6 state and `Order` borsh are unchanged.
use super::route::RouteClass;
use super::{ContTerms, OrderVia, E_Q_BUSY};
use near_sdk::borsh::{self, BorshDeserialize, BorshSerialize};
use near_sdk::json_types::{U128, U64};
#[cfg(test)]
use near_sdk::serde::Deserialize;
use near_sdk::serde::Serialize;
use near_sdk::{env, AccountId};

pub const MAX_OPEN_ROUTES: usize = 16;
/// A lock whose holder's callback never ran (out of gas) expires after this many blocks.
pub const LOCK_TTL_BLOCKS: u64 = 300;
/// R2-09 escape for a continuation whose callback never ran (out of gas, a panic): its route keeps
/// `pending` forever (nothing may clear it, see `Route::pending`), and its fire mark (C70-78:
/// `fire_continuation` opens one for this many blocks, `upgrade::mark_in_flight`) holds the owner's
/// upgrade doors and the auto-apply no longer than its window. Derived from the code, not guessed:
/// - `pending` is set only by `fire_continuation` and covers only that fire's own receipt chain:
///   [mt_balance_of view -> on_cont_refund_check ->] verifier.ft_withdraw (token ft_transfer +
///   resolve) -> on_cont_pulled [-> the swap leg (ft_transfer_call / curve batch, its DEX receipts
///   and resolve) -> on_cont_swapped]: about a dozen receipts, each normally in the next block.
///   The 1Click windows (quote deadline, CONT_MAX_NS 30 min, the refund after the deadline) fall
///   between fires, while the route is Funded and NOT pending, so they hold nothing here.
/// - The same fire's Q lock already treats its holder as dead after LOCK_TTL_BLOCKS (another route
///   may then take Q), so the bound is that one: > 20x the longest legit chain.
pub const ROUTE_PENDING_TTL_BLOCKS: u64 = LOCK_TTL_BLOCKS;
/// Card queue-contract WP5b (end state 3, "24/7 never strands a user"): a fire still pending this many blocks after it
/// set `pending` has a last callback that never ran and never will (out of gas, a panic). Its continuation route then
/// counts as expired (`Route::expired`: no slot, closed by the sweep) and its order fire no longer holds the upgrade
/// doors (`fires::order_stranded`). ROUTE_PENDING_TTL_BLOCKS + 24 receipts x 400 blocks = 9,900 blocks (~97 min at
/// ~0.59 s a block):
/// - the longest chain a fire's `pending` clear waits on is 18 receipts, a Chain sell order with its fee hop: Q view,
///   leg 1 (ft_transfer_call, the venue's ft_on_transfer, 2 receipts of the venue's own, ft_resolve_transfer), Q view,
///   on_chain_measured, leg 2 (the same 5), on_chain_settled, wrap ft_balance_of, on_sell_fee, near_withdraw,
///   on_sell_fee_final (chain/exec.rs `dispatch_chain`, `chain_mid`; lib.rs `finish_settle_keep`, `on_sell_fee`). A
///   continuation's is at most 10 (ft_withdraw, the token's ft_transfer, intents' resolve, on_cont_pulled, the swap
///   leg's 5, on_cont_swapped). 24 leaves 6 for a venue whose ft_on_transfer chains more than 2;
/// - a receipt waits at most about 400 blocks behind its shard's delayed queue: congestion control stops a shard taking
///   transactions at 320 PGas of delayed receipts (`max_congestion_incoming_gas` 400 PGas,
///   `reject_tx_congestion_threshold` 0.8, nearcore `core/parameters/res/runtime_configs/parameters.yaml:380, :393-396`
///   at 68d59e1f9, live at protocol 88) and a chunk runs 1 PGas (docs/facts/external-facts.md A20).
///
/// Only the slot, the escrowed fee's count and the doors wait that long: the Q lock ends at LOCK_TTL_BLOCKS, so the
/// pulled tokens are the owner's plain balance from then on.
pub const STRAND_BLOCKS: u64 = ROUTE_PENDING_TTL_BLOCKS + 24 * 400;
/// Continuation ids: `execute_order(order_id >= CONT_BASE)`; ordinary order ids stay below.
pub const CONT_BASE: u64 = 1 << 63;
/// A continuation may be fired at most this long after its IntentsSwap.
pub const CONT_MAX_NS: u64 = 30 * 60 * 1_000_000_000;
/// F1 (external audit): a Funded, not pending intents route is closed (`Expired`) this long after
/// the later of its quote and continuation deadlines. By then 1Click has delivered or refunded
/// (its refund follows the quote deadline), so a route still Funded can't be ended by a pull any
/// more: its delivery was moved by `owner_withdraw_from_intents`, or a sibling continuation took
/// part of it (routing C.3).
pub const ROUTE_EXPIRY_GRACE_NS: u64 = 24 * 3_600 * 1_000_000_000;
/// F1: the quote deadline counts at most this long after the continuation deadline (itself at
/// most CONT_MAX_NS after funding), so a far signed deadline can't hold a route (and the tokens
/// it reserves, also from the owner) open: a route expires at most ~48.5 h after funding.
/// v1.7 (A-03): IntentsSell routes only; an IntentsBuy route takes BUY_QUOTE_SPAN_NS.
pub const ROUTE_QUOTE_SPAN_NS: u64 = 24 * 3_600 * 1_000_000_000;
/// v1.7 (A-03, UNR-C-02): an IntentsBuy route's quote deadline counts up to this long after its
/// continuation deadline, the `max_quote_deadline_h` ceiling (168 h), so its refund pull (allowed
/// once the quote deadline has passed) is reachable before expiry for every value of the limit,
/// and a route funded on 1.6.0 with an uncapped signed deadline is still bounded.
pub const BUY_QUOTE_SPAN_NS: u64 = 168 * 3_600 * 1_000_000_000;

const K_ROUTE: &[u8] = b"rt";
const K_ROUTE_INDEX: &[u8] = b"ri";
/// v1.7 (queue-contract WP5b): the listed Held route ids, in `ri` order (oldest first), at most MAX_HELD_LISTED after
/// any save. `save_route` caps the Held listing from this one record and loads no route (1.6.0 loaded every listed
/// route, ~0.087 TGas each, inside fixed-budget callbacks). Kept exact by `save_route` (the only writer of a route's
/// state to or from Held, and of a Held route's index entry; `expire_routes` closes Funded routes only) and built by
/// `migrate_routes`. Absent = none.
pub(crate) const K_ROUTE_HELD: &[u8] = b"rh";
/// v1.7 (queue-contract WP5b, CTO 25 Nov 11:50Z): the listed in-flight routes (Funded / Pulled, expired-unswept ones
/// included), one `Flight` each, in `ri` order. `in_flight_count` counts the slots from this one record and loads no
/// route: 1.6.0 loaded every listed route (~0.087 TGas each, 96 at the code's bound = ~8.35 TGas) inside the
/// fixed-budget `on_chain_measured` (`route_slot_free`, exec.rs:714) and `on_chain_funded` (the new Funded route's
/// `save_route`). Kept exact by `save_route` (every route state change but a close, chain/exec.rs and lib.rs call
/// nothing else) and `expire_routes` (the only close outside it); built by `migrate_routes`. Absent = none.
pub(crate) const K_ROUTE_FLIGHT: &[u8] = b"rp";
/// v1.7 (card queue-contract W24, CTO fix 3): `rp` is incomplete. Set by `migrate_routes` on an index past
/// MIGRATE_ROUTE_READS (only 1.6.0 reaches one), which it does not read. While it is set, `close_expired` takes its
/// candidates from a walk of `ri` instead of `rp`; the sweep that leaves `ri` within MIGRATE_ROUTE_READS rebuilds `rp`
/// (and `rh`) with migrate's own read and removes it. Empty value; absent = `rp` exact.
pub(crate) const K_ROUTE_FLIGHT_PARTIAL: &[u8] = b"rx";
const K_CONT: &[u8] = b"rk";
const K_CONT_NEXT: &[u8] = b"rn";
pub(crate) const K_LOCK: &[u8] = b"lk";
const K_ESCROW: &[u8] = b"fe";
const K_VIA: &[u8] = b"ov";
const K_ROUTE_ORDER: &[u8] = b"ro";
pub const K_ROUTE_ORDER_IDS: &[u8] = b"rc";
/// v1.7 (T10, T13; docs/contracts/ta-170-time-rules.md "Decisions", NL-46 / NL-47): the owner's route terms, `rq` =
/// (most seconds a 1Click trade quote may be old at its execute, most seconds a buy's continuation may follow its
/// funding). Absent = 1.6.0's 60 s and 30 min. The signed deadline and minimum, and the stored `min_final`, still bind.
pub(crate) const K_ROUTE_TERMS: &[u8] = b"rq";
/// T10's default (TRADE_QUOTE_MAX_AGE_NS) and ceiling (NL-46: 300 s; the trade marker lives past it).
pub const QUOTE_AGE_MIN_S: u32 = 1;
pub const QUOTE_AGE_MAX_S: u32 = 300;
/// T13's default (CONT_MAX_NS) and ceiling (NL-47: 6 h).
pub const CONT_MIN_S: u32 = 60;
pub const CONT_MAX_MAX_S: u32 = 6 * 3_600;

/// (quote age, continuation span) in ns: the owner's, else the defaults.
pub fn route_terms() -> (u64, u64) {
    match read::<(u32, u32)>(K_ROUTE_TERMS) {
        Some((q, c)) => (u64::from(q) * 1_000_000_000, u64::from(c) * 1_000_000_000),
        None => (super::quote::TRADE_QUOTE_MAX_AGE_NS, CONT_MAX_NS),
    }
}

/// The owner's terms (seconds), each in its bounds (E_ROUTE_TERMS); `None` keeps the current value.
pub fn set_route_terms(quote_age_s: Option<u32>, cont_max_s: Option<u32>) -> (u32, u32) {
    let (q0, c0) = route_terms();
    let q = quote_age_s.unwrap_or((q0 / 1_000_000_000) as u32);
    let c = cont_max_s.unwrap_or((c0 / 1_000_000_000) as u32);
    if !(QUOTE_AGE_MIN_S..=QUOTE_AGE_MAX_S).contains(&q) || !(CONT_MIN_S..=CONT_MAX_MAX_S).contains(&c) {
        env::panic_str("E_ROUTE_TERMS");
    }
    write(K_ROUTE_TERMS, &(q, c));
    (q, c)
}

/// v1.7 (WP5 5e): `sf` + route id: the fee bps an IntentsSell route's pull charges (the Chain
/// dispatch's effective fee, plan §3.5 `fee`); absent for a route a 1.6.0 dispatch funded.
pub const K_SELL_FEE: &[u8] = b"sf";

#[derive(
    near_sdk::borsh::BorshSerialize,
    near_sdk::borsh::BorshDeserialize,
    Serialize,
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub enum RouteKind {
    IntentsBuy,
    IntentsSell,
    Chain,
}

#[derive(
    near_sdk::borsh::BorshSerialize,
    near_sdk::borsh::BorshDeserialize,
    Serialize,
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub enum RouteState {
    Funded,
    Pulled,
    Done,
    Held,
    Refunded,
    /// F1: closed by `expire_routes` (appended: borsh index 5; earlier states keep theirs).
    Expired,
}

#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Serialize, Clone, Debug, PartialEq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct Route {
    pub kind: RouteKind,
    pub q: AccountId,
    /// What was funded into 1Click (intents kinds) or credited by leg 1 (Chain, held).
    pub origin: AccountId,
    pub deposit_address: String,
    pub funded: U128,
    pub quote_amount: U128,
    pub q_min: U128,
    pub q_quoted: U128,
    pub slippage_bps: u16,
    pub fee_escrow: U128,
    pub cont: Option<ContTerms>,
    pub cont_deadline_ns: U64,
    pub quote_deadline_ns: U64,
    /// Q (or wNEAR for sells / refunds) pulled into the wallet for THIS route.
    pub credited: U128,
    /// Q spent by this route's leg 2.
    pub spent: U128,
    pub state: RouteState,
    pub cont_id: U64,
    /// A continuation is in flight (second fire: E_ORDER_PENDING). Only that fire's callbacks
    /// clear it. A fire whose callback never ran is never fired again: its pull may have delivered
    /// (untracked Q / wNEAR now in the wallet), so a re-fire could pull or spend twice and a
    /// clear could release its escrowed fee or credit a refund wrongly. Its funds stay reachable
    /// by the owner's own doors (withdraw once the Q lock expires, `owner_withdraw_from_intents`).
    /// WP5b (3): STRAND_BLOCKS after the fire the route counts as expired: the sweep closes it
    /// (`expire_routes`: its escrowed fee paid, as at expiry, never released as a refund).
    pub pending: bool,
    /// Block height of the fire that set `pending` (`ROUTE_PENDING_TTL_BLOCKS`).
    pub pending_height: U64,
}

impl Route {
    /// A continuation of this route may still be in flight: `pending`, fired less than
    /// ROUTE_PENDING_TTL_BLOCKS ago. Read by `reserves`, the owner's force pull (`abandon_reserving`) and
    /// `migrate` (a 1.6.x continuation, which opened no mark); the upgrade doors read the fire's mark
    /// (C70-78). The route is unchanged.
    pub fn pending_live(&self) -> bool {
        self.pending && env::block_height() < self.pending_height.0.saturating_add(ROUTE_PENDING_TTL_BLOCKS)
    }

    /// F1: when a Funded, not pending route expires: `max(quote, cont deadline)` (the quote's
    /// at most ROUTE_QUOTE_SPAN_NS past the continuation's) + ROUTE_EXPIRY_GRACE_NS.
    /// v1.7 (A-03): an IntentsBuy route's quote counts up to BUY_QUOTE_SPAN_NS past the
    /// continuation's, so it lives until its (capped) quote deadline + the grace: the refund pull
    /// after 1Click's deadline is reachable. Its `quote_deadline_ns` is capped at funding +
    /// `max_quote_deadline_h` (`check_intents_swap`); one funded on 1.6.0 holds its signed deadline.
    pub fn expires_at(&self) -> u64 {
        let cont = self.cont_deadline_ns.0;
        let span = if self.kind == RouteKind::IntentsBuy { BUY_QUOTE_SPAN_NS } else { ROUTE_QUOTE_SPAN_NS };
        let quote = self.quote_deadline_ns.0.min(cont.saturating_add(span));
        quote.max(cont).saturating_add(ROUTE_EXPIRY_GRACE_NS)
    }

    /// F1: a Funded, not pending route past `expires_at`. It reserves nothing and holds no slot
    /// from then on, even before `expire_routes` settles it.
    /// WP5b (3): or a stranded one, in flight (Funded / Pulled) and pending STRAND_BLOCKS after its fire.
    pub fn expired(&self, now: u64) -> bool {
        if self.pending {
            return matches!(self.state, RouteState::Funded | RouteState::Pulled)
                && env::block_height() >= self.pending_height.0.saturating_add(STRAND_BLOCKS);
        }
        self.state == RouteState::Funded && now > self.expires_at()
    }

    /// V16-07 + F1: this route's tokens in the intents balance are its own (refused to the
    /// device's and the owner's `withdraw_from_intents`, and to rescue): Funded, not expired, and
    /// either not pending or with its continuation still possibly in flight (a stuck fire past
    /// ROUTE_PENDING_TTL_BLOCKS can never fire again, so it protects nothing).
    pub fn reserves(&self, now: u64) -> bool {
        self.state == RouteState::Funded && !self.expired(now) && (!self.pending || self.pending_live())
    }
}

fn key(prefix: &[u8], id: &[u8]) -> Vec<u8> {
    [prefix, id].concat()
}

/// F2 (external audit): a record that doesn't decode fails closed (E_STATE). Read as absent, a
/// route in an older layout vanished: no longer in flight, nothing reserved, its escrow orphaned.
fn read<T: BorshDeserialize>(k: &[u8]) -> Option<T> {
    env::storage_read(k).map(|b| borsh::from_slice(&b).unwrap_or_else(|_| env::panic_str("E_STATE")))
}

fn write<T: BorshSerialize>(k: &[u8], v: &T) {
    env::storage_write(k, &borsh::to_vec(v).unwrap_or_else(|_| env::panic_str("E_STATE")));
}

pub fn route_index() -> Vec<String> {
    read(K_ROUTE_INDEX).unwrap_or_default()
}

/// True when any listed `IntentsBuy` or `IntentsSell` route is live in flight
/// (`Funded` or `Pulled`, and not expired).
pub fn intents_routes_live() -> bool {
    let now = env::block_timestamp();
    route_index().into_iter().any(|id| {
        load_route(&id).is_some_and(|r| {
            matches!(r.kind, RouteKind::IntentsBuy | RouteKind::IntentsSell)
                && matches!(r.state, RouteState::Funded | RouteState::Pulled)
                && !r.expired(now)
        })
    })
}

pub fn load_route(id: &str) -> Option<Route> {
    read(&key(K_ROUTE, id.as_bytes()))
}

/// The listed Held route ids, in `ri` order (`K_ROUTE_HELD`).
pub fn held_index() -> Vec<String> {
    read(K_ROUTE_HELD).unwrap_or_default()
}

fn write_held(h: &[String]) {
    if h.is_empty() {
        env::storage_remove(K_ROUTE_HELD);
    } else {
        write(K_ROUTE_HELD, &h);
    }
}

/// B5 (CTO ruling 2): the storage one Held record under `id` takes while listed: the protocol's 40 B a record, its key
/// (`rt` + id), its value (`Route`'s borsh: 162 fixed bytes with the three strings' length prefixes, + q + origin; a
/// hold's deposit_address is empty and it has no `cont`) and its id in `ri` and in `rh` (4 + len each). Measured by
/// tests/tests/v170_route_gas.rs `held_record_storage`.
pub fn held_bytes(id: &str, q: &AccountId, origin: &AccountId) -> u64 {
    let id = id.len() as u64;
    40 + K_ROUTE.len() as u64
        + id
        + 162
        + q.as_str().len() as u64
        + origin.as_str().len() as u64
        + 2 * (4 + id)
}

/// `ri` and `rh` themselves when a Held save creates them (40 + a 2-byte key + an empty borsh Vec's 4 each).
pub const HELD_INDEX_BYTES: u64 = 2 * (40 + 2 + 4);

/// Held routes kept in the index (for views / the UI's Convert) beyond the in-flight ones; the
/// oldest Held route is unlisted when a newer one needs the room, and its record freed (B5, CTO ruling 2: readable by
/// id while listed, then by its `route_unlisted` event, which carries its q and amount; the Q stays in the account's
/// balances).
pub const MAX_HELD_LISTED: usize = 32;

fn in_flight(st: RouteState) -> bool {
    matches!(st, RouteState::Funded | RouteState::Pulled)
}

/// One listed in-flight route in `K_ROUTE_FLIGHT`: what `Route::expired` reads of it, so the slot count needs no
/// route record. Borsh = the tuple (String, u64, Option<u64>).
#[derive(BorshSerialize, BorshDeserialize, Clone, Debug, PartialEq)]
#[borsh(crate = "near_sdk::borsh")]
pub(crate) struct Flight {
    id: String,
    /// `expires_at()` of a Funded route that is not pending; u64::MAX while pending or Pulled (F1: neither expires by
    /// time).
    until: u64,
    /// `pending_height` while `pending` (WP5b (3): it counts until STRAND_BLOCKS after it), else None.
    pending_height: Option<u64>,
}

impl Flight {
    fn of(id: &str, r: &Route) -> Self {
        let until = if r.state == RouteState::Funded && !r.pending { r.expires_at() } else { u64::MAX };
        Flight { id: id.to_string(), until, pending_height: r.pending.then_some(r.pending_height.0) }
    }

    /// Still takes a slot: exactly `!r.expired(now)` for its Funded / Pulled route (`Route::expired`, its two arms).
    fn live(&self, now: u64, height: u64) -> bool {
        match self.pending_height {
            Some(h) => height < h.saturating_add(STRAND_BLOCKS),
            None => now <= self.until,
        }
    }
}

fn flights() -> Vec<Flight> {
    read(K_ROUTE_FLIGHT).unwrap_or_default()
}

fn write_flights(f: &[Flight]) {
    if f.is_empty() {
        env::storage_remove(K_ROUTE_FLIGHT);
    } else {
        write(K_ROUTE_FLIGHT, &f);
    }
}

fn live_flights(f: &[Flight]) -> usize {
    let (now, height) = (env::block_timestamp(), env::block_height());
    f.iter().filter(|x| x.live(now, height)).count()
}

/// Where a route listed at `ri[p]` goes in `sub`, a subsequence of `ri` (`rh`, `rp`) without it: after the entries
/// listed before it (`before` = `ri[..p]`, one pass).
fn ri_place<T>(before: &[String], sub: &[T], id: impl Fn(&T) -> &str) -> usize {
    before.iter().fold(0, |k, x| if k < sub.len() && x == id(&sub[k]) { k + 1 } else { k })
}

/// In-flight routes (Funded / Pulled): the only ones that take one of the 16 slots (V16-05). An
/// expired route (F1) takes none. WP5b: counted from `K_ROUTE_FLIGHT`, loading no route.
pub fn in_flight_count() -> usize {
    live_flights(&flights())
}

/// A new in-flight route fits (checked BEFORE anything is funded).
pub fn route_slot_free() -> bool {
    in_flight_count() < MAX_OPEN_ROUTES
}

/// INDEP-5: a route by id for `route_live` / `get_route`. A listed record fails closed (E_STATE,
/// F2); an unlisted one (Done / Refunded / Expired / an unlisted Held, which `migrate_routes`
/// doesn't rewrite) that doesn't decode is a finished pre-9a0dd084 route: read as absent.
pub fn load_route_by_id(id: &str) -> Option<Route> {
    if route_index().iter().any(|x| x == id) {
        return load_route(id);
    }
    env::storage_read(&key(K_ROUTE, id.as_bytes())).and_then(|b| borsh::from_slice(&b).ok())
}

/// V16-08: a stored route that is still live (in flight or held) under this id.
pub fn route_live(id: &str) -> bool {
    load_route_by_id(id)
        .is_some_and(|r| !matches!(r.state, RouteState::Done | RouteState::Refunded | RouteState::Expired))
}

/// V16-08: the id of a NEW route. Refused while a live route has it (ids are unique for a
/// route's life: overwriting would orphan its escrow / spend / continuation), and a device execute
/// can't use the `order:` prefix of order fires.
pub fn check_route_id(id: &str, order_fire: bool) -> Result<(), &'static str> {
    if !order_fire && id.starts_with("order:") {
        return Err("E_BAD_OP");
    }
    if route_live(id) {
        return Err("E_ROUTE_EXISTS");
    }
    Ok(())
}

/// v1.7 (C70-42 slice B, B2; plan §2.5): a new `Op::Route`'s id. Its holds live under `<id>:0`, `<id>:<m>` and
/// `<id>:x<m>` for its `mids` middles, so the id is refused (`E_ROUTE_EXISTS`) while a live record sits under any of
/// them too: a client order id reused past the dedupe window never overwrites a live Held record.
pub fn check_route_ids(id: &str, mids: usize, order_fire: bool) -> Result<(), &'static str> {
    check_route_id(id, order_fire)?;
    let mut ids = std::iter::once(format!("{id}:0"))
        .chain((1..=mids).flat_map(|m| [format!("{id}:{m}"), format!("{id}:x{m}")]));
    if ids.any(|k| route_live(&k)) {
        return Err("E_ROUTE_EXISTS");
    }
    Ok(())
}

/// Writes a route. V16-05: only in-flight routes (Funded / Pulled) take one of the 16 slots
/// (E_ROUTES_FULL); a Held route needs no slot (nothing fires it) and stays listed up to
/// MAX_HELD_LISTED (oldest unlisted first, its record freed: `route_unlisted{id, q, amount}`, B5). Done / Refunded
/// routes leave the index (the record stays readable).
/// WP5b: the slot count and this route's `K_ROUTE_FLIGHT` entry come from that one record, read only when the route
/// is or was in flight (a Held save, W16's callbacks, reads none).
pub fn save_route(id: &str, r: &Route) -> Result<(), &'static str> {
    let mut idx = route_index();
    let listed = !matches!(r.state, RouteState::Done | RouteState::Refunded | RouteState::Expired);
    let pos = idx.iter().position(|x| x == id);
    let now = env::block_timestamp();
    let old = pos.and_then(|_| load_route(id));
    let was_in_flight = old.as_ref().is_some_and(|o| in_flight(o.state) && !o.expired(now));
    // listed in flight before (its entry) or now
    if in_flight(r.state) || old.as_ref().is_some_and(|o| in_flight(o.state)) {
        let mut fl = flights();
        if in_flight(r.state) && !was_in_flight && live_flights(&fl) >= MAX_OPEN_ROUTES {
            return Err("E_ROUTES_FULL");
        }
        // its entry follows its state, at its `ri` place (`pos`, before `idx` changes below)
        let at = fl.iter().position(|f| f.id == id);
        let changed = match (at, in_flight(r.state)) {
            (Some(i), true) => {
                let f = Flight::of(id, r);
                let c = fl[i] != f;
                fl[i] = f;
                c
            }
            (Some(i), false) => {
                fl.remove(i);
                true
            }
            (None, true) => {
                let k = pos.map_or(fl.len(), |p| ri_place(&idx[..p], &fl, |f| f.id.as_str()));
                fl.insert(k, Flight::of(id, r));
                true
            }
            (None, false) => false,
        };
        if changed {
            write_flights(&fl);
        }
    }
    match (pos, listed) {
        (None, true) => idx.push(id.to_string()),
        (Some(p), false) => {
            idx.remove(p);
        }
        _ => {}
    }
    // cap the Held listing: unlist the oldest Held routes beyond MAX_HELD_LISTED. Only a Held
    // save can add one (INDEP-2: no scan of every listed route on other saves). WP5b: from `rh`,
    // loading only the one pushed off (B5); a listed Held route that leaves Held (or the index) leaves `rh`
    if r.state != RouteState::Held {
        if old.is_some_and(|o| o.state == RouteState::Held) {
            let mut h = held_index();
            h.retain(|x| x != id);
            write_held(&h);
        }
        write(K_ROUTE_INDEX, &idx);
        write(&key(K_ROUTE, id.as_bytes()), r);
        return Ok(());
    }
    let mut h = held_index();
    if !h.iter().any(|x| x == id) {
        // `rh` is a subsequence of `ri`: a route listed before (Funded / Pulled -> Held) goes in at its `ri` place
        // (one pass over the ids before it), a new one last
        let k = pos.map_or(h.len(), |p| ri_place(&idx[..p], &h, |x| x.as_str()));
        h.insert(k, id.to_string());
    }
    let over = h.len().saturating_sub(MAX_HELD_LISTED);
    let gone: Vec<String> = h.iter().filter(|x| x.as_str() != id).take(over).cloned().collect();
    for g in &gone {
        idx.retain(|x| x != g);
        // B5 (CTO ruling 2, B3 ruling 4): the record is freed, so the Held listing bounds the NEAR its storage locks;
        // its q and amount (what its `route_held` said: credited - spent) go in the event. A Held record holds no
        // escrow (a buy's is settled before it goes Held: `on_cont_pulled`) and nothing fires it (`cont_step` needs
        // Funded), so nothing reads it after this
        let held = load_route(g).map_or(String::new(), |o| {
            format!(",\"q\":\"{}\",\"amount\":\"{}\"", o.q, o.credited.0.saturating_sub(o.spent.0))
        });
        env::storage_remove(&key(K_ROUTE, g.as_bytes()));
        route_event("route_unlisted", &format!("{{\"id\":{}{held}}}", crate::jstr(g)));
    }
    h.retain(|x| !gone.contains(x));
    write_held(&h);
    write(K_ROUTE_INDEX, &idx);
    write(&key(K_ROUTE, id.as_bytes()), r);
    Ok(())
}

/// Next continuation id (>= CONT_BASE), mapped to route `id`.
pub fn new_cont(id: &str) -> u64 {
    let n: u64 = read(K_CONT_NEXT).unwrap_or(CONT_BASE);
    write(K_CONT_NEXT, &(n + 1));
    write(&key(K_CONT, &n.to_le_bytes()), &id.to_string());
    n
}

pub fn cont_route(cont_id: u64) -> Option<String> {
    read(&key(K_CONT, &cont_id.to_le_bytes()))
}

// ---------- per-Q lock ----------

/// (holder route id, expiry block height)
pub fn lock_of(q: &str) -> Option<(String, u64)> {
    read::<(String, u64)>(&key(K_LOCK, q.as_bytes())).filter(|(_, exp)| env::block_height() < *exp)
}

/// E_Q_BUSY while another route holds `q` (expired locks don't count).
pub fn assert_free(q: &str) {
    if busy(q) {
        env::panic_str(E_Q_BUSY);
    }
}

/// True (with a `q_busy` event) while a lock holds `q`. R2-05 send-time re-check: a callback that
/// sends a token `run` checked free only at the execute (a Chain's leg 1, a gated swap, a gated
/// Chain's Q) settles as a failed swap instead of moving a token locked since.
pub fn busy(q: &str) -> bool {
    let Some((holder, _)) = lock_of(q) else {
        return false;
    };
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"q_busy\",\"data\":{{\"q\":\"{q}\",\"holder\":{}}}}}",
        crate::jstr(&holder)
    ));
    true
}

/// N-7: True while `token` is locked OR (`token == wrap` and the `#wnear_out` measure lock is active),
/// so wNEAR inflows cannot collide with an active U1/measure window.
pub fn busy_in(token: &str, wrap: &AccountId) -> bool {
    busy(token) || (token == wrap.as_str() && busy(crate::unwrap::K_MEASURE))
}

/// N-7: `E_Q_BUSY` while `busy_in(token, wrap)` holds.
pub fn assert_free_in(token: &str, wrap: &AccountId) {
    if busy_in(token, wrap) {
        env::panic_str(E_Q_BUSY);
    }
}

pub fn lock(q: &str, holder: &str) {
    assert_free(q);
    write(&key(K_LOCK, q.as_bytes()), &(holder.to_string(), env::block_height() + LOCK_TTL_BLOCKS));
}

/// True while `holder` holds `q`. C70-58: the send-time check of a callback about to move its locked token: a lock
/// the owner released (`release_lock`) or one past its TTL moves nothing.
pub fn holds(q: &str, holder: &str) -> bool {
    lock_of(q).is_some_and(|(h, _)| h == holder)
}

/// C70-42 slice B, B3 (plan §2.3): a route's layer callback renews a lock it still holds, so a middle that waits
/// through layers is never past its TTL or the owner's release window while the route works. Only a lock `holder`
/// still holds (`holds`): one the owner released or past its TTL stays gone (false), so the caller holds the middle.
pub fn renew(q: &str, holder: &str) -> bool {
    if !holds(q, holder) {
        return false;
    }
    write(&key(K_LOCK, q.as_bytes()), &(holder.to_string(), env::block_height() + LOCK_TTL_BLOCKS));
    true
}

/// C70-58 (time rules D4): the owner frees a lock whose holder can no longer release it (its callback died: else the
/// lock holds its whole TTL). Refused (`E_LOCK_LIVE`) until the lock is SETTLE_WINDOW_BLOCKS old, the bound on a
/// holder's whole chain that runs, so a release can't race a fire that is still working or cost a Nearrr buy its fee
/// (`lock_expired` pays none). A holder landing later never moves the token: every callback that sends it checks
/// `holds` first (`chain_mid`, `on_cont_pulled`) and a Nearrr buy settles unproven. Removes the record and nothing else:
/// no funds move, and the marks stay (`in_flight` still ends at that callback or its fallback).
pub fn release_lock(q: &str) {
    let Some((holder, exp)) = lock_of(q) else {
        crate::fail("E_NO_LOCK");
    };
    let taken = exp.saturating_sub(LOCK_TTL_BLOCKS);
    if env::block_height() < taken.saturating_add(crate::upgrade::SETTLE_WINDOW_BLOCKS) {
        crate::fail("E_LOCK_LIVE");
    }
    env::storage_remove(&key(K_LOCK, q.as_bytes()));
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"lock_released\",\"data\":{{\"token\":\"{q}\",\"holder\":{},\"by\":\"owner\"}}}}",
        crate::jstr(&holder)
    ));
}

/// Releases `q` if `holder` still holds it (an expired lock re-taken by another route stays).
pub fn unlock(q: &str, holder: &str) {
    let k = key(K_LOCK, q.as_bytes());
    if read::<(String, u64)>(&k).is_some_and(|(h, _)| h == holder) {
        env::storage_remove(&k);
    }
}

// ---------- fee escrow (kept liquid, counted by the reserve check) ----------

pub fn escrow_total() -> u128 {
    read(K_ESCROW).unwrap_or(0)
}

pub fn escrow_add(x: u128) {
    write(K_ESCROW, &escrow_total().saturating_add(x));
}

pub fn escrow_sub(x: u128) {
    write(K_ESCROW, &escrow_total().saturating_sub(x));
}

// ---------- a Chain order's legs ----------

pub fn load_via(order_id: u64) -> Option<OrderVia> {
    read(&key(K_VIA, &order_id.to_le_bytes()))
}

pub fn save_via(order_id: u64, v: &OrderVia) {
    write(&key(K_VIA, &order_id.to_le_bytes()), v);
}

pub fn remove_via(order_id: u64) {
    env::storage_remove(&key(K_VIA, &order_id.to_le_bytes()));
}

// ---------- a Route order's class ----------

pub fn route_order_ids() -> Vec<u64> {
    read(K_ROUTE_ORDER_IDS).unwrap_or_default()
}

fn set_route_order_ids(ids: &[u64]) {
    if ids.is_empty() {
        env::storage_remove(K_ROUTE_ORDER_IDS);
    } else {
        write(K_ROUTE_ORDER_IDS, &ids.to_vec());
    }
}

pub fn load_order_route(order_id: u64) -> Option<RouteClass> {
    read(&key(K_ROUTE_ORDER, &order_id.to_le_bytes()))
}

pub fn save_order_route(order_id: u64, r: &RouteClass) {
    write(&key(K_ROUTE_ORDER, &order_id.to_le_bytes()), r);
    let mut ids = route_order_ids();
    if let Err(i) = ids.binary_search(&order_id) {
        ids.insert(i, order_id);
        set_route_order_ids(&ids);
    }
}

pub fn remove_order_route(order_id: u64) {
    remove_order_routes(&[order_id]);
}

pub fn remove_order_routes(gone: &[u64]) {
    let mut ids = route_order_ids();
    if ids.is_empty() {
        return;
    }
    let before = ids.len();
    for &order_id in gone {
        if let Ok(i) = ids.binary_search(&order_id) {
            ids.remove(i);
            env::storage_remove(&key(K_ROUTE_ORDER, &order_id.to_le_bytes()));
        }
    }
    if ids.len() != before {
        set_route_order_ids(&ids);
    }
}

/// v1.7 (WP5 5e): an IntentsSell route's frozen fee bps (None = a 1.6.0 receipt: nothing stored).
pub fn save_sell_fee(id: &str, fee_bps: Option<u16>) {
    if let Some(b) = fee_bps {
        write(&key(K_SELL_FEE, id.as_bytes()), &b);
    }
}

/// The route's frozen fee bps without removing it (used for reserve pre-checks).
pub fn sell_fee(id: &str) -> Option<u16> {
    read(&key(K_SELL_FEE, id.as_bytes()))
}

/// The route's frozen fee bps, removed (its pull, refund or expiry ends the route).
pub fn take_sell_fee(id: &str) -> Option<u16> {
    let k = key(K_SELL_FEE, id.as_bytes());
    let b = env::storage_read(&k).and_then(|b| borsh::from_slice::<u16>(&b).ok());
    env::storage_remove(&k);
    b
}

const K_CONT_DCL: &[u8] = b"cdcl";

pub(crate) fn set_cont_dcl_check(rid: &str, on: bool) {
    let k = key(K_CONT_DCL, rid.as_bytes());
    if on {
        env::storage_write(&k, &[1]);
    } else {
        env::storage_remove(&k);
    }
}

pub(crate) fn take_cont_dcl_check(rid: &str) -> bool {
    env::storage_remove(&key(K_CONT_DCL, rid.as_bytes()))
}

pub fn route_event(name: &str, data: &str) {
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"{name}\",\"data\":{data}}}"
    ));
}

/// V16-07: while an intents route is Funded, its tokens in this account's intents balance belong
/// to it (the delivery, or the refund of the origin): the device's `withdraw_from_intents` can't
/// move them, so a refund pull can't be faked and a delivery can't be pulled around the route.
/// Buy: q (delivery) and wNEAR (origin); sell: Q (origin) and wNEAR (delivery).
pub fn intents_token_reserved(token: &AccountId, wrap: &AccountId) -> bool {
    let now = env::block_timestamp();
    route_index().iter().filter_map(|id| load_route(id)).any(|r| {
        r.reserves(now)
            && matches!(r.kind, RouteKind::IntentsBuy | RouteKind::IntentsSell)
            && (token == &r.q || token == &r.origin || token == wrap)
    })
}

/// Exactly the tokens `intents_token_reserved` protects now (view `get_intents_reserved`): wNEAR
/// and each reserving route's Q and origin, first-seen order, no duplicates.
pub fn intents_reserved_tokens(wrap: &AccountId) -> Vec<AccountId> {
    let now = env::block_timestamp();
    let mut out: Vec<AccountId> = vec![];
    for r in route_index().iter().filter_map(|id| load_route(id)) {
        if r.reserves(now) && matches!(r.kind, RouteKind::IntentsBuy | RouteKind::IntentsSell) {
            for t in [wrap, &r.q, &r.origin] {
                if !out.contains(t) {
                    out.push(t.clone());
                }
            }
        }
    }
    out
}

/// queue-contract WP5b W20 (CTO 25 Nov 13:38Z): the most one close of `close_expired` may burn: the route's load and
/// rewrite, its `rs` / `rf` / `sf` removals and its fee's reserve check. Derived from the lead's rows, not measured
/// here: a 1Click funding `execute` burnt 16.086 TGas at 47 listed with no close and 32.381 at 95 listed with 32
/// closes; less the 48 more listed routes 1.6.0's walk loaded (~0.087 TGas each), ~0.38-0.42 TGas a close. At 2x
/// (the config rule, docs/contracts/ta-170-config-pages.md:508-509), rounded up. The sandbox row
/// `w20_continuation_fire_at_64_expired_routes` prints the measured value the lead sets this from.
pub const ROUTE_CLOSE_GAS: u64 = 1_000_000_000_000;
/// W20: the most a call's closing writes may burn once it has closed any (derived from nearcore's storage fees, the
/// `door_profile` table in contracts/tests/tests/v170_wp5b_rows.rs, at the code's bound of 96 listed ids of up to
/// 64 B): `ri` read and rewritten (~6.5 kB: 0.056 + 0.037 to read, 0.064 + 0.203 + 0.210 evicted to write), `rp`
/// likewise (~8.2 kB, ~0.64), `fe`, the one event (up to 64 ids, ~4.4 kB of log) and the one fee transfer (~0.22):
/// ~2 TGas, at 2x. The same row prints it.
pub const SWEEP_TAIL_GAS: u64 = 4_000_000_000_000;

/// W20: a close may still run: the gas left of the prepaid covers `keep` (what the rest of the call needs: its ops' or
/// calls' gas and its own budget), the closing writes and one more close (each close burns at most ROUTE_CLOSE_GAS,
/// the writes at most SWEEP_TAIL_GAS, so a sweep that checks this before each close leaves `keep` whole).
pub fn sweep_fits(keep: u64) -> bool {
    let left = env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
    left >= keep.saturating_add(SWEEP_TAIL_GAS + ROUTE_CLOSE_GAS)
}

/// W20: the listed routes past their expiry or strand bound and not closed yet, from `rp` (one read, no route).
pub fn expired_listed() -> usize {
    let (now, height) = (env::block_timestamp(), env::block_height());
    flights().iter().filter(|f| !f.live(now, height)).count()
}

/// F1: closes expired routes once (`Funded` -> `Expired`). Its escrowed fee is paid (conservative: the delivery may
/// have happened; the same reserve rule as `pay_fee`), its spend record dropped (the spend stays counted, as for a paid
/// route), and it leaves the index. Idempotent: an `Expired` route is never expired again. A later delivery or refund
/// is plain intents balance (`withdraw_from_intents` / `owner_withdraw_from_intents`).
/// WP5b (3): the same for a stranded route (`Route::expired`, STRAND_BLOCKS): its fee paid as the delivery may have
/// happened, Q already pulled stays in the wallet; nothing else moves.
///
/// INDEP-2: one pass; the index (`ri`, and `rp` without the closed ids) and the escrow total are written once at the
/// end, the paid fees go in one transfer.
/// v1.7 (A-02, UNR-C-15): bounded. At most `batch` expired routes are closed per call (oldest listed first); ONE event
/// per call, `routes_expired{count, ids, fee_paid_total, fee_skipped_total, remaining}` (`remaining`: the expired
/// routes this call left listed; 0 = none is left), never one per route (a receipt holds at most 100 logs). The rest
/// are closed by later calls; meanwhile an expired route reserves nothing and takes no slot (`expired`).
/// W20 (CTO 25 Nov 13:38Z): gas-metered, and it loads only the routes it closes. The candidates come from `rp` (one
/// read: `Flight::live` is exactly `!Route::expired`, in `ri` order), each re-checked on its record; a close runs only
/// while `sweep_fits(keep)`, so the sweep never takes the gas the rest of its call needs, and closes nothing (reads
/// nothing) when there is no gas beyond it. Returns how many it closed.
pub fn expire_routes(fee_recipient: &AccountId, batch: usize, keep: u64) -> usize {
    close_expired(fee_recipient, batch, keep, 0, keep)
}

/// W24 (CTO fix 3): the most the marked walk's tail may burn per byte of `ri` beyond SWEEP_TAIL_GAS: `ri` rewritten
/// (nearcore's storage_write_value_byte 31.0 Mgas + storage_write_evicted_byte 32.1 Mgas) and its ids copied and
/// encoded in wasm, ~70 Mgas a byte; at 2x, rounded up. Only a marked index is longer than SWEEP_TAIL_GAS's 96 ids.
pub const RI_BYTE_GAS: u64 = 150_000_000;

/// The gas left of the prepaid.
fn gas_left() -> u64 {
    env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas())
}

/// One sweep's fee bookkeeping: the escrow total once read, the fees paid in it (one transfer at the end, INDEP-2,
/// counted out of liquid meanwhile) and the ones the reserve kept.
#[derive(Default)]
struct Closing {
    escrow: Option<u128>,
    pay: u128,
    skipped: u128,
}

impl Closing {
    /// Closes the expired route `id` (F1 / WP5b (3), the doc of `close_expired`): its fee paid or kept, its records
    /// dropped, its record written Expired.
    fn close(&mut self, id: &str, mut r: Route) {
        let x = r.fee_escrow.0;
        if x > 0 {
            let e = self.escrow.unwrap_or_else(escrow_total).saturating_sub(x);
            self.escrow = Some(e);
            r.fee_escrow = U128(0);
            let liquid = crate::liquid_balance().saturating_sub(self.pay);
            // UNR-G-05: subtract pending_key_hold() alongside route escrow_total
            let held = e.saturating_add(crate::pending_key_hold());
            if crate::policy::check_reserve(liquid.saturating_sub(held), x).is_ok() {
                self.pay += x;
            } else {
                self.skipped += x;
            }
        }
        crate::drop_route_spend(id);
        crate::fires::Rf::remove(r.cont_id.0);
        // only an IntentsSell route holds one (review n3: no read for the other kinds)
        if r.kind == RouteKind::IntentsSell {
            take_sell_fee(id);
        }
        r.state = RouteState::Expired;
        // WP5b (3): a stranded route's `pending` ends with it, as `abandon_reserving` ends a forced one's
        r.pending = false;
        write(&key(K_ROUTE, id.as_bytes()), &r);
    }
}

/// W20: `expire_routes`, the first `need` closes allowed down to `need_keep` (<= `keep`): the closes an op needs for
/// itself (a new route's room under `max_listed_routes`) run on its own budget, never on its ops' gas; the closes past
/// them, at most `batch` in all, only on gas beyond `keep`.
/// W24 (CTO fix 3): while `rp` is incomplete (K_ROUTE_FLIGHT_PARTIAL, a 1.6.0 index past MIGRATE_ROUTE_READS) the
/// candidates are every listed route, walked in `ri` order, each record read and re-checked as above. The walk is
/// gas-metered the same way, per walked record (ROUTE_CLOSE_GAS: a record it reads and leaves costs less than a
/// close), and its tail counts `ri`'s real size (RI_BYTE_GAS). `remaining` is then the listed routes past where it
/// stopped (not read: each may be expired), so it is 0 only when the walk reached the end. The sweep that leaves `ri`
/// within MIGRATE_ROUTE_READS rebuilds `rp` on the gas beyond `keep` (`rebuild_flights`), with closes or none. No op
/// depends on it: meanwhile `expired_listed` and the slot count read the partial `rp`, so a new intents route is
/// refused E_ROUTES_FULL until the rebuild (fails closed).
pub fn close_expired(
    fee_recipient: &AccountId,
    batch: usize,
    keep: u64,
    need: usize,
    need_keep: u64,
) -> usize {
    let floor = |n: usize| if n < need { need_keep } else { keep };
    if !sweep_fits(floor(0)) {
        return 0;
    }
    let partial = env::storage_has_key(K_ROUTE_FLIGHT_PARTIAL);
    let (now, height) = (env::block_timestamp(), env::block_height());
    let fl = flights();
    let mut c = Closing::default();
    let mut closed: Vec<String> = vec![];
    let mut ids_bytes: usize = 0;
    const MAX_EXPIRED_IDS_BYTES: usize = 12_000;
    // the expired routes this call leaves listed (`remaining`); once out of gas or batch, it stays out
    let mut left = 0;
    let idx = if partial {
        let b = env::storage_read(K_ROUTE_INDEX).unwrap_or_default();
        let tail = SWEEP_TAIL_GAS.saturating_add(RI_BYTE_GAS.saturating_mul(b.len() as u64));
        let all: Vec<String> = if b.is_empty() {
            vec![]
        } else {
            borsh::from_slice(&b).unwrap_or_else(|_| env::panic_str("E_STATE"))
        };
        let mut kept = Vec::with_capacity(all.len());
        let mut it = all.into_iter();
        while let Some(id) = it.next() {
            let fits = gas_left() >= floor(closed.len()).saturating_add(tail + ROUTE_CLOSE_GAS);
            if closed.len() >= batch.max(need) || !fits {
                left = 1 + it.len();
                kept.push(id);
                kept.extend(it);
                break;
            }
            // its record re-checked (a pre-9a0dd084 one rewritten first, as `migrate_routes` does)
            match read_listed(&id).map(|(r, _)| r).filter(|r| r.expired(now)) {
                Some(r) => {
                    let add = crate::jstr(&id).len() + usize::from(!closed.is_empty());
                    if !closed.is_empty() && ids_bytes + add > MAX_EXPIRED_IDS_BYTES {
                        left = 1 + it.len();
                        kept.push(id);
                        kept.extend(it);
                        break;
                    }
                    c.close(&id, r);
                    ids_bytes += add;
                    closed.push(id);
                }
                None => kept.push(id),
            }
        }
        kept
    } else {
        let mut stop = false;
        for f in fl.iter().filter(|f| !f.live(now, height)) {
            let add = crate::jstr(f.id.as_str()).len() + usize::from(!closed.is_empty());
            if stop
                || closed.len() >= batch.max(need)
                || !sweep_fits(floor(closed.len()))
                || (!closed.is_empty() && ids_bytes + add > MAX_EXPIRED_IDS_BYTES)
            {
                stop = true;
                left += 1;
                continue;
            }
            let id = f.id.as_str();
            // its record re-checked: a route that doesn't read as expired stays as it is
            let Some(r) = load_route(id).filter(|r| r.expired(now)) else {
                continue;
            };
            c.close(id, r);
            ids_bytes += add;
            closed.push(f.id.clone());
        }
        if closed.is_empty() {
            return 0;
        }
        let mut idx = route_index();
        idx.retain(|x| !closed.contains(x));
        idx
    };
    if !closed.is_empty() {
        write(K_ROUTE_INDEX, &idx);
        // WP5b: a closed route was in flight (`Route::expired` holds for Funded / Pulled only): its slot entry goes too
        write_flights(&fl.into_iter().filter(|f| !closed.contains(&f.id)).collect::<Vec<_>>());
        if let Some(e) = c.escrow {
            write(K_ESCROW, &e);
        }
        let ids = closed.iter().map(|i| crate::jstr(i)).collect::<Vec<_>>().join(",");
        route_event(
            "routes_expired",
            &format!(
                "{{\"count\":{},\"ids\":[{ids}],\"fee_paid_total\":\"{}\",\"fee_skipped_total\":\"{}\",\"remaining\":{left}}}",
                closed.len(),
                c.pay,
                c.skipped
            ),
        );
        if c.pay > 0 {
            near_sdk::Promise::new(fee_recipient.clone())
                .transfer(near_sdk::NearToken::from_yoctonear(c.pay))
                .detach();
        }
    }
    // W24: the marked walk left `ri` within MIGRATE_ROUTE_READS: `rp` rebuilt on the gas beyond `keep` (each record
    // read within ROUTE_CLOSE_GAS, the `rh` / `rp` writes within SWEEP_TAIL_GAS), else by a later sweep
    if partial
        && idx.len() <= MIGRATE_ROUTE_READS
        && gas_left()
            >= keep.saturating_add(SWEEP_TAIL_GAS + ROUTE_CLOSE_GAS.saturating_mul(idx.len() as u64))
    {
        rebuild_flights(idx);
    }
    closed.len()
}

/// v1.7 (A-02): a new intents route (IntentsSwap at its execute, a Chain's 1Click leg 2 before its funding) is
/// listed only while the index holds fewer than `max` routes (`max_listed_routes`, expired-unswept ones included):
/// `E_ROUTES_FULL`. Held routes are capped on their own (MAX_HELD_LISTED), so the index stays bounded.
/// W20: the op that lists one closes the expired routes it needs for the room first (`run`, `close_expired`).
pub fn listing_room(max: usize) -> bool {
    route_index().len() < max
}

/// v1.7 (A-03): the listed routes whose tokens in the intents balance `token` is one of now (as
/// `intents_token_reserved`): the owner's `force` pull closes these first.
pub fn reserving(token: &AccountId, wrap: &AccountId) -> Vec<(String, Route)> {
    let now = env::block_timestamp();
    route_index()
        .into_iter()
        .filter_map(|id| load_route(&id).map(|r| (id, r)))
        .filter(|(_, r)| {
            r.reserves(now)
                && matches!(r.kind, RouteKind::IntentsBuy | RouteKind::IntentsSell)
                && (token == &r.q || token == &r.origin || token == wrap)
        })
        .collect()
}

/// F2: the Route layout before 9a0dd084 (no `pending_height`), written by earlier 1.6 builds
/// (testnet). 1.5 has no routes.
#[derive(BorshDeserialize)]
#[borsh(crate = "near_sdk::borsh")]
struct RoutePre {
    kind: RouteKind,
    q: AccountId,
    origin: AccountId,
    deposit_address: String,
    funded: U128,
    quote_amount: U128,
    q_min: U128,
    q_quoted: U128,
    slippage_bps: u16,
    fee_escrow: U128,
    cont: Option<ContTerms>,
    cont_deadline_ns: U64,
    quote_deadline_ns: U64,
    credited: U128,
    spent: U128,
    state: RouteState,
    cont_id: U64,
    pending: bool,
}

/// v1.7 (A-02, UNR-C-15; queue-contract 9 Nov): the most listed routes `migrate` reads. 1.6.0 has no bound on its
/// index (expired routes stay listed until a sweep, and nothing sweeps a 1Click sell's own execute: 1.6.0
/// chain/store.rs:206-217, lib.rs:519-520), and the upgrade batch runs on what the 1.6.0 door leaves: at least
/// GAS_MIGRATE_MIN 20 TGas (1.6.0 upgrade.rs:37, :170-186), about 95 through the signed door at 1,048 routes. A read
/// costs ~0.084 TGas (measured, WP7 ceiling row), so an unbounded walk can't fit it.
///
/// Skipping a longer index loses no continuation in flight (F3 stays exact). On 1.6.0 a continuation is in flight only
/// within ROUTE_PENDING_TTL_BLOCKS of its fire (`pending_live`), and its fire closes every expired route first
/// (1.6.0 chain/exec.rs:777, all of them or the fire reverts on the log limit). Left listed then: the in-flight routes,
/// at most MAX_OPEN_ROUTES 16 not expired (store.rs:215), and at most MAX_HELD_LISTED 32 Held (store.rs:225-238). Inside
/// that window an expired route is one of those 16 (expiry is at least ROUTE_EXPIRY_GRACE_NS 24 h after a deadline), and
/// a new one needs one of their slots: at most 16 + 16 + 32 = 64 listed while a continuation can be in flight. 1.7.0's
/// own index stays under max_listed_routes' ceiling 64 + 32 Held. 128 clears both, and every index the app lets a
/// 1.6.0 account reach (its 40-route guard + 16 + 32): at most ~11 TGas of reads.
pub const MIGRATE_ROUTE_READS: usize = 128;

/// F2 (`migrate`): rewrites every listed route stored in the pre-9a0dd084 layout into the current
/// one (`pending_height` 0: a pending one stops counting as in flight at once, as a stuck fire would
/// after ROUTE_PENDING_TTL_BLOCKS). Anything else that doesn't decode stays E_STATE. Returns how
/// many were rewritten, and whether a listed route has a continuation in flight (`pending_live`, the
/// route half of `upgrade::in_flight`, read after the rewrite as before). v1.7 (A-02): one read of each
/// listed route for both. An index longer than MIGRATE_ROUTE_READS is not read at all: (0, false). (Mainnet's 1.6.0,
/// cca18512, writes the current layout and its own migrate rewrote the old one, 1.6.0 lib.rs:481; the old layout is
/// left only on testnet accounts of 1 Oct builds before 9a0dd084, and an index of theirs past the bound stays E_STATE:
/// fails closed.)
/// WP5b: the same read builds `rh` (K_ROUTE_HELD), the listed Held ids in `ri` order (1.6.0 keeps none). Past the bound
/// `rh` is left as it is: exact on a 1.7 reinstall; on such a 1.6.0 index (unreachable through the app, above) its Held
/// routes (1.6.0 capped them at 32) stay listed until each leaves Held, and the cap counts only the newer ones.
/// WP5b (CTO 25 Nov 11:50Z): and `rp` (K_ROUTE_FLIGHT), the listed Funded / Pulled routes in `ri` order, each as it reads
/// after the rewrite (`pending_height` 0 for an old layout), from scratch. Past the bound `rp` is removed: such an index
/// is 1.6.0's (1.7.0's own stays under 96, above), so an `rp` there is absent or a stale one a downgrade left, whose
/// entries for routes 1.6.0 ended no save would ever remove (slots taken for good). Without it the count misses that
/// index's in-flight routes (1.6.0 held at most MAX_OPEN_ROUTES 16) until each is saved again or closed: at most 16
/// more in flight on such an account, every walk still bounded by the listing cap.
/// W24 (CTO fix 3): past the bound it also sets K_ROUTE_FLIGHT_PARTIAL, so the sweeps (`close_expired`) walk `ri`
/// until it is within the bound, then rebuild `rp` and `rh` with this same read (`rebuild_flights`). Without the
/// marker nothing read those expired routes (W20's sweeps read `rp` only): the index never shrank, every new intents
/// route was E_ROUTES_FULL for good and their escrowed fees were never paid. Within the bound the read clears it
/// (a reinstall).
pub fn migrate_routes() -> (u32, bool) {
    let idx = route_index();
    if idx.len() > MIGRATE_ROUTE_READS {
        env::storage_remove(K_ROUTE_FLIGHT);
        env::storage_write(K_ROUTE_FLIGHT_PARTIAL, &[]);
        return (0, false);
    }
    rebuild_flights(idx)
}

/// `migrate_routes`' bounded read of the listed routes `idx` (at most MIGRATE_ROUTE_READS): each read once (a
/// pre-9a0dd084 record rewritten), `rh` and `rp` written from scratch, the W24 marker (K_ROUTE_FLIGHT_PARTIAL)
/// removed. Returns how many were rewritten, and whether one has a continuation in flight (`pending_live`).
fn rebuild_flights(idx: Vec<String>) -> (u32, bool) {
    let mut n = 0;
    let mut live = false;
    let mut held = vec![];
    let mut fl = vec![];
    for id in idx {
        let Some((r, rewritten)) = read_listed(&id) else { continue };
        n += u32::from(rewritten);
        live |= r.pending_live();
        if in_flight(r.state) {
            fl.push(Flight::of(&id, &r));
        }
        if r.state == RouteState::Held {
            held.push(id);
        }
    }
    write_held(&held);
    write_flights(&fl);
    env::storage_remove(K_ROUTE_FLIGHT_PARTIAL);
    (n, live)
}

/// F2: the listed route `id` in the current layout, a record in the pre-9a0dd084 one rewritten first (`true`).
/// None: no record. Anything else that doesn't decode fails closed (E_STATE).
fn read_listed(id: &str) -> Option<(Route, bool)> {
    let k = key(K_ROUTE, id.as_bytes());
    let b = env::storage_read(&k)?;
    if let Ok(r) = borsh::from_slice::<Route>(&b) {
        return Some((r, false));
    }
    let o: RoutePre = borsh::from_slice(&b).unwrap_or_else(|_| env::panic_str("E_STATE"));
    let r = Route {
        kind: o.kind,
        q: o.q,
        origin: o.origin,
        deposit_address: o.deposit_address,
        funded: o.funded,
        quote_amount: o.quote_amount,
        q_min: o.q_min,
        q_quoted: o.q_quoted,
        slippage_bps: o.slippage_bps,
        fee_escrow: o.fee_escrow,
        cont: o.cont,
        cont_deadline_ns: o.cont_deadline_ns,
        quote_deadline_ns: o.quote_deadline_ns,
        credited: o.credited,
        spent: o.spent,
        state: o.state,
        cont_id: o.cont_id,
        pending: o.pending,
        pending_height: U64(0),
    };
    write(&k, &r);
    Some((r, true))
}

/// F2 (`migrate`): a stored Chain-order via that doesn't decode (the layout before V16-01, without
/// the leg-1 bounds; earlier 1.6 builds). Such an order can never fire safely.
pub fn via_unreadable(order_id: u64) -> bool {
    env::storage_read(&key(K_VIA, &order_id.to_le_bytes()))
        .is_some_and(|b| borsh::from_slice::<OrderVia>(&b).is_err())
}

fn scrub_rid(rid: &str) {
    if let Some(b) = env::storage_read(&key(K_ROUTE, rid.as_bytes())) {
        if let Ok(r) = borsh::from_slice::<Route>(&b) {
            env::storage_remove(&key(K_LOCK, r.q.as_bytes()));
        } else if let Ok(r) = borsh::from_slice::<RoutePre>(&b) {
            env::storage_remove(&key(K_LOCK, r.q.as_bytes()));
        }
    }
    env::storage_remove(&key(K_ROUTE, rid.as_bytes()));
    env::storage_remove(&key(crate::K_ROUTE_SPEND, rid.as_bytes()));
    env::storage_remove(&key(K_SELL_FEE, rid.as_bytes()));
    env::storage_remove(&key(K_CONT_DCL, rid.as_bytes()));
    crate::stake::release(rid);
}

/// C70-50 (Phase 4, UNR-E-11 + UNR-E-28): paged cleanup of all route, continuation, escrow, lock,
/// and route-term keys. `cursor` is a 0-based offset from `CONT_BASE` (reusing `cz.state_cursor`
/// with zero `CloseState` layout change). Returns `true` when complete.
pub(crate) fn clear_state_for_close_page(extra_flight_ids: &[String], cursor: &mut u64, gas_keep: u64) -> bool {
    let gas_left = || env::prepaid_gas().as_gas().saturating_sub(env::used_gas().as_gas());
    if *cursor == 0 {
        for id in route_index() {
            scrub_rid(&id);
        }
        for id in held_index() {
            scrub_rid(&id);
        }
        for f in flights() {
            scrub_rid(&f.id);
        }
        if let Some(rx) = env::storage_read(K_ROUTE_FLIGHT_PARTIAL)
            .and_then(|b| borsh::from_slice::<Vec<String>>(&b).ok())
        {
            for id in rx {
                scrub_rid(&id);
            }
        }
        for id in extra_flight_ids {
            crate::stake::release(id);
        }
        // UNR-E-28: clear middle-token locks BEFORE removing `ro<oid>` records.
        for oid in route_order_ids() {
            if let Some(ro) = load_order_route(oid) {
                for m in ro.mid_tokens() {
                    clear_lock(m.as_str());
                }
            }
            env::storage_remove(&key(K_ROUTE_ORDER, &oid.to_le_bytes()));
        }
    }
    let next_cont: u64 = read(K_CONT_NEXT).unwrap_or(CONT_BASE);
    let mut done_here = 0usize;
    while CONT_BASE.saturating_add(*cursor) < next_cont {
        if done_here >= 100 || gas_left() < gas_keep {
            return false;
        }
        let cid = CONT_BASE.saturating_add(*cursor);
        let rk = key(K_CONT, &cid.to_le_bytes());
        if let Some(rid) = read::<String>(&rk) {
            scrub_rid(&rid);
        }
        env::storage_remove(&rk);
        crate::fires::Rf::remove(cid);
        crate::fires::remove_revision(cid);
        *cursor += 1;
        done_here += 1;
    }
    env::storage_remove(K_ROUTE_INDEX);
    env::storage_remove(K_ROUTE_HELD);
    env::storage_remove(K_ROUTE_FLIGHT);
    env::storage_remove(K_ROUTE_FLIGHT_PARTIAL);
    env::storage_remove(K_ROUTE_ORDER_IDS);
    env::storage_remove(K_CONT_NEXT);
    env::storage_remove(K_ESCROW);
    true
}

pub(crate) fn clear_lock(q: &str) {
    env::storage_remove(&key(K_LOCK, q.as_bytes()));
}
