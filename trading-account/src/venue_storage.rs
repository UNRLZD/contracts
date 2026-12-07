//! v1.7 (WP6, P-01; plan §2.4 P-01, §5.3, §5.7; docs/money-flows/venue-storage-top-up.md):
//! `Op::VenueStorageDeposit{venue, amount}`, a top-up of the account's own storage at a venue
//! whose entry allows one (Plach). A 1.6.0 `StorageDeposit` always sends `registration_only: true`,
//! which Plach refunds in full once the account is registered, so its storage stayed at its first
//! 0.005 N for good.
//! - The call: `venue.storage_deposit{"account_id": self}` with deposit = `amount`, no
//!   `registration_only`, `GAS_STORAGE_DEPOSIT`; in the venue's batch with this execute's other
//!   ops there (a registration, a `deposit_near`), so a failed batch refunds it whole.
//! - Device only (`execute`; a fire's `check_order_op` and a continuation refuse it), on a venue
//!   on for a trade, with `VENUE_TOP_UP` on (new entries only), an exact-id entry whose
//!   `storage_top_up_op` > 0; `0 < amount <= storage_top_up_op`.
//! - Spend: counted in the day's and the trade's caps; RESERVE kept (the execute's reserve rule).
//! - The sink bound (the coordinator's real-time decision, docs/contracts/ta-170-time-rules.md P7:
//!   no daily window): each top-up <= the entry's `storage_top_up_op`, the most one execute's
//!   registrations can need (Plach: 0.0125 N = 1,250 B; a 34-character account's first pair and 3
//!   more tokens of 64-character ids take 1,194 B, plach-storage-topup.md §1.1); MAX_OPS of them an
//!   execute; every one counted as spend (the owner's caps). No time period.
//! - `on_venue_storage`: a failed deposit (a paused venue, a failed batch) came back to the account
//!   (the runtime refunds a failed receipt's deposit), so the day's spend gets it back, if the day
//!   is still the one it was counted in.
use crate::platform::dispatch::{Dispatch, Use};
use crate::*;

/// `on_venue_storage`'s own burn (loading excluded), measured in the sandbox
/// (tests/tests/v170_venue_storage.rs asserts it stays below), and its budget. v1.7 B2, C70-42, CTO 26 Nov: the WP5b 2x rule at the worst state, 2.0 MB + 256 seen ids, c70_29's 1,024 orders where it runs; tests/tests/v170_config.rs cb_table:
/// 3 -> 8 from 5.690 TGas at 2.0 MB.
pub(crate) const BURN_VS_CB: u64 = 8 * TGAS;
pub(crate) const GAS_VS_CB: u64 = cb_gas(BURN_VS_CB + CB_MARGIN);

/// One planned top-up: what `run` dispatches and `on_venue_storage` may give back.
pub(crate) struct TopUp {
    pub venue: AccountId,
    pub amount: u128,
}

/// `run` step 4 for a `VenueStorageDeposit` (device execute only: `run` refuses it on a fire before
/// this): the checks. Returns the top-up and the gas it attaches (the call and `on_venue_storage`;
/// `run` adds the action fee of the call).
pub(crate) fn plan(d: &Dispatch, venue: &AccountId, amount: u128) -> (TopUp, u64) {
    d.require(platform::model::F_VENUE_TOP_UP);
    if venue == &env::current_account_id() {
        fail("E_BAD_OP");
    }
    let r = d.venue(venue.as_str(), Use::TRADE);
    // exact-id entries only (a factory row's venues are tokens, never a storage venue)
    if r.by_label() || r.id != venue.as_str() || r.spec.storage_top_up_op.0 == 0 {
        fail("E_BAD_DEX");
    }
    if amount == 0 || amount > r.spec.storage_top_up_op.0 {
        fail("E_BAD_OP");
    }
    env::log_str(&format!(
        "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"venue_storage_deposit\",\"data\":{{\"venue\":\"{venue}\",\"amount\":\"{amount}\"}}}}"
    ));
    let gas = GAS_STORAGE_DEPOSIT * TGAS + GAS_VS_CB + GAS_PER_ACTION * TGAS;
    (TopUp { venue: venue.clone(), amount }, gas)
}

/// `run` step 7: `on_venue_storage` after the venue's batch (attached once every action of this
/// execute is in its batch).
pub(crate) fn then_report(t: &TopUp, batch: near_sdk::PromiseIndex, day_start: u64) {
    // C70-58: its own mark: a swap beside it settles on its own time
    let mark = upgrade::mark_in_flight(upgrade::SETTLE_WINDOW_BLOCKS);
    let args = near_sdk::borsh::to_vec(&(&t.venue, U128(t.amount), U64(day_start), Some(U64(mark))))
        .unwrap_or_else(|_| crate::fail("E_STATE"));
    env::promise_then(
        batch,
        env::current_account_id(),
        "on_venue_storage",
        &args,
        NearToken::from_yoctonear(0),
        Gas::from_gas(GAS_VS_CB),
    );
}

#[near]
impl TradingAccount {
    /// v1.7 (WP6, P-01): the venue's batch with the top-up. Success: the storage is the venue's
    /// (Plach keeps it for this account). Failed: the deposit came back, so the day's spend gets it
    /// back if it is still that day; `venue_storage_returned{venue, amount}`.
    #[private]
    pub fn on_venue_storage(
        &mut self,
        #[serializer(borsh)] venue: AccountId,
        #[serializer(borsh)] amount: U128,
        #[serializer(borsh)] day_start: U64,
        #[serializer(borsh)] mark: Option<U64>,
    ) {
        upgrade::clear_in_flight(mark);
        if near_sdk::is_promise_success() {
            return;
        }
        if self.day.start_ns == day_start.0 {
            self.day.spent_yocto = self.day.spent_yocto.saturating_sub(amount.0);
        }
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"venue_storage_returned\",\"data\":{{\"venue\":\"{venue}\",\"amount\":\"{}\"}}}}",
            amount.0
        ));
    }
}
