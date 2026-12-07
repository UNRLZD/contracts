//! v1.7 (WP8, plan §3.6 `init`, checklist S21/S22): an account factory 1.4.0 creates on
//! platform-kind code is created under the published config.
//!
//! - `follow` (the owner's choice, inside the signed creation message or the owner's own
//!   `create_account` call) is stored first; absent = on.
//! - `platform` (absent: an older factory, or the factory's balance was below its floor and it
//!   logged `allocation_deferred`; the account then asks with `request_allocation`): the fixed
//!   allocation is written, paid by what the factory attached, then the effective config (the
//!   factory's `get_platform_pages` value as it was in the creating receipt: the restrictions, every narrowing
//!   page, then at most one published additive page, C70-77 Q2 = B and §A.2 a) applies at once: no 72 h,
//!   since the owner creates the account under that config. Its growth is paid by the rest of the
//!   payment; what the payment doesn't cover is refused by name as on any sync (the next sync pays).
//!   What is left goes back to the factory in the same receipt, so `platform_paid` is exactly the
//!   storage the platform paid for, and a close returns exactly that (CA14).
use super::controls::{set_follow, BY_OWNER};
use super::model::N_PAGES;
use super::{allocate_fresh, save, try_load_light};
use crate::*;

/// What factory 1.4.0 passes to `init` on platform-kind code (its `PlatformInit`).
#[near(serializers = [json])]
#[derive(Clone, Debug)]
pub struct PlatformInit {
    /// The text of the factory's `get_platform_pages` value (C70-77: the restrictions, the narrowing pages, the
    /// additive pages up to the first published one).
    pub config: String,
    /// What the factory attached for the fixed allocation and the config's items.
    pub paid: U128,
}

/// `init`'s optional `platform` and `follow` arguments, read from its raw JSON arguments (the
/// factory's; the generated parser ignores fields it doesn't name). Arguments that name them in a
/// form this code can't read fail `init` (`E_INIT_ARGS`): the factory refunds the creation.
pub(crate) fn init_args() -> (Option<PlatformInit>, Option<bool>) {
    #[derive(near_sdk::serde::Deserialize)]
    #[serde(crate = "near_sdk::serde")]
    struct Args {
        #[serde(default)]
        platform: Option<PlatformInit>,
        #[serde(default)]
        follow: Option<bool>,
    }
    match env::input().filter(|i| !i.is_empty()) {
        None => (None, None),
        Some(i) => match serde_json::from_slice::<Args>(&i) {
            Ok(a) => (a.platform, a.follow),
            Err(_) => fail("E_INIT_ARGS"),
        },
    }
}

impl TradingAccount {
    /// `init`'s platform part (before the automation install and the registrations, so its
    /// storage is measured alone).
    pub(crate) fn init_platform(
        &mut self,
        platform: Option<PlatformInit>,
        follow: Option<bool>,
    ) -> Vec<(String, u8)> {
        if follow == Some(false) {
            set_follow(false, BY_OWNER);
        }
        let Some(p) = platform else { return vec![] };
        let paid = p.paid.0;
        let byte = env::storage_byte_cost().as_yoctonear();
        let before = env::storage_usage();
        let cost = |from: u64| (env::storage_usage().saturating_sub(from) as u128).saturating_mul(byte);
        if paid == 0 {
            // UNR-D-01 (2A): fund fixed allocation + initial config from the TA's own balance above headroom.
            let avail = env::account_balance()
                .as_yoctonear()
                .saturating_sub((before as u128).saturating_mul(byte))
                .saturating_sub(crate::policy::RESERVE + crate::WRAP_STORAGE + 2_500 * byte);
            allocate_fresh(self.fee.fee_bps, 0);
            let alloc = cost(before);
            if alloc > avail {
                env::storage_remove(super::records::K_PX);
                env::storage_remove(super::records::K_PC);
                env::storage_remove(super::records::K_PS);
                return vec![];
            }
            let (applied, slots) = self.apply_config_init(p.config.as_bytes(), avail - alloc);
            let unread = N_PAGES as u32 - applied.count_ones();
            let used = cost(before);
            env::log_str(&format!(
                "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"config_allocated\",\"data\":{{\"platform_paid\":\"0\",\"self_paid\":\"{used}\",\"returned\":\"0\",\"rl_missing\":0,\"unread\":{unread}}}}}"
            ));
            return slots;
        }
        allocate_fresh(self.fee.fee_bps, paid);
        let alloc = cost(before);
        if alloc > paid {
            fail("E_ALLOCATION_DEPOSIT");
        }
        // C70-77 (Q2 = B): the pages the read leaves out are counted (`unread`), and the executor syncs them
        let (applied, slots) = self.apply_config_init(p.config.as_bytes(), paid - alloc);
        let unread = N_PAGES as u32 - applied.count_ones();
        let used = cost(before);
        // `apply_config` keeps the records' growth within the deposit it was given
        let back = paid.saturating_sub(used);
        let old = try_load_light().unwrap_or_else(|_| fail("E_STATE"));
        let mut new = old.clone();
        if let Some(px) = new.px.as_mut() {
            px.platform_paid = used;
        }
        save(&old, &new);
        if back > 0 {
            Promise::new(env::predecessor_account_id()).transfer(NearToken::from_yoctonear(back)).detach();
        }
        env::log_str(&format!(
            "EVENT_JSON:{{\"standard\":\"nttrade\",\"version\":\"1\",\"event\":\"config_allocated\",\"data\":{{\"platform_paid\":\"{used}\",\"returned\":\"{back}\",\"rl_missing\":0,\"unread\":{unread}}}}}"
        ));
        slots
    }
}
