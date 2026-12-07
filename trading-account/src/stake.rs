//! v1.7 (C70-42 slice B B5, CTO Ruling 4, docs/contracts/c70-42-slice-b-plan.md "B5 storage rulings"): the storage
//! stake. A flight whose callbacks can write storage stakes that worst growth at its admission (the execute that
//! schedules them), as the value bytes of one record under `sk` + the flight's id. Staked storage is out of every
//! spend: liquid NEAR (`liquid_balance`) leaves it out, and the protocol buys a later tx's prepaid gas only from NEAR
//! above the account's storage (nearcore 2.14.1 `verifier.rs:377-385`, external-facts A5d), which an escrow counter
//! could not keep. Each callback of the flight shrinks the stake by the storage it grew (`env::storage_usage()` at its
//! end less at its start), so its own net growth is 0 and it never meets LackBalanceForState; the flight's last
//! callback removes what is left. The protocol checks an account's storage once, after the receipt (not per write),
//! so where in a callback the shrink runs does not matter. Op::Route is its first user (lib.rs `run`, chain/exec.rs
//! `on_route_layer`, `route_end`); WP-stake moves every other growing callback onto it before 1.7.0 ships.
use near_sdk::env;

/// `sk` + flight id: the stake record, its value `bytes` zero bytes.
pub const K_STAKE: &[u8] = b"sk";

fn key(id: &str) -> Vec<u8> {
    [K_STAKE, id.as_bytes()].concat()
}

/// Stakes `bytes` for flight `id` (a record of 40 + its key + `bytes`, written before the door reads liquid NEAR, so
/// the door admits only when liquid covers RESERVE with the stake already out of it). False when `id` already holds a
/// stake (the caller refuses: a live flight's stake is never overwritten).
pub fn take(id: &str, bytes: u64) -> bool {
    let k = key(id);
    if env::storage_has_key(&k) {
        return false;
    }
    env::storage_write(&k, &vec![0u8; bytes as usize]);
    true
}

/// A callback of flight `id` that began at storage usage `since` gives up the stake it grew into: the record's value
/// shrinks by `env::storage_usage() - since` (nothing when the callback freed more than it wrote), down to empty.
pub fn shrink(id: &str, since: u64) {
    let grown = env::storage_usage().saturating_sub(since);
    if grown == 0 {
        return;
    }
    let k = key(id);
    if let Some(v) = env::storage_read(&k) {
        let left = (v.len() as u64).saturating_sub(grown);
        env::storage_write(&k, &vec![0u8; left as usize]);
    }
}

/// Flight `id`'s last callback: the stake is gone (nothing when it held none).
pub fn release(id: &str) {
    env::storage_remove(&key(id));
}

/// UNR-D-22: removes an orphaned stake record for `id` if present (`true` if existed, `false` if not).
pub(crate) fn release_orphaned(id: &str) -> bool {
    env::storage_remove(&key(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::testing_env;

    #[test]
    fn release_orphaned_removes_existing_stake_and_leaves_others() {
        testing_env!(VMContextBuilder::new().build());
        assert!(!release_orphaned("missing"));

        assert!(take("orphaned-1", 128));
        assert!(take("live-2", 64));
        assert!(env::storage_has_key(&key("orphaned-1")));

        assert!(release_orphaned("orphaned-1"));
        assert!(!env::storage_has_key(&key("orphaned-1")));
        assert!(!release_orphaned("orphaned-1"));
        assert!(env::storage_has_key(&key("live-2")));
    }
}
