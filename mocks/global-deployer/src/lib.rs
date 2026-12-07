//! Staged & single-tx NEP-591 global contract publisher (codeHash mode) and plain code installer.
//! Used on mainnet and testnet for WASMs larger than one transaction (max_transaction_size
//! 1,572,864 B, protocol 86+), and in near-workspaces 0.23 tests (which lack DeployGlobalContract).
//!
//! Staged path (docs/contracts/ta-170-size-feasibility.md §3.2, §7 item 3): a wasm arrives in
//! chunks, one transaction each (`stage`), and one call re-assembles them: `publish` as global
//! code from a receipt to itself (removing all staged chunks so storage stake is reclaimed),
//! `install` as this account's own code (also removing chunks before deploy). Both check sha256
//! against the hash they are given. All methods take no `self` (never read/write `STATE`) and
//! enforce `only_self()` so only the deployer account's own keys may call them.
use near_sdk::{env, near, Promise};

#[near(contract_state)]
#[derive(Default)]
pub struct Deployer {}

fn only_self() {
    if env::predecessor_account_id() != env::current_account_id() {
        env::panic_str("E_SELF");
    }
}

fn chunk_key(i: u32) -> Vec<u8> {
    [b"c".as_slice(), &i.to_le_bytes()].concat()
}

/// Chunks 0..n, in order, checked against `code_hash` (sha256).
fn assemble(n: u32, code_hash: &[u8; 32]) -> Vec<u8> {
    let mut code = Vec::new();
    for i in 0..n {
        code.extend_from_slice(
            &env::storage_read(&chunk_key(i)).unwrap_or_else(|| env::panic_str("E_CHUNK")),
        );
    }
    if &env::sha256_array(&code) != code_hash {
        env::panic_str("E_CODE_HASH");
    }
    code
}

#[near]
impl Deployer {
    /// The one-transaction form (the whole wasm is one argument): self-authorized only (UNR-E-03).
    pub fn deploy(#[serializer(borsh)] code: Vec<u8>) {
        only_self();
        Promise::new(env::current_account_id()).deploy_global_contract(code).detach();
    }

    /// Stores chunk `index` (a resent chunk overwrites its own index, never lands twice).
    pub fn stage(#[serializer(borsh)] index: u32, #[serializer(borsh)] chunk: Vec<u8>) {
        only_self();
        env::storage_write(&chunk_key(index), &chunk);
    }

    /// Publishes chunks 0..chunks as global code (codeHash mode) if they hash to `code_hash`,
    /// removing all staged chunk keys to reclaim temporary staging stake (UNR-E-03).
    pub fn publish(#[serializer(borsh)] chunks: u32, #[serializer(borsh)] code_hash: [u8; 32]) {
        only_self();
        let code = assemble(chunks, &code_hash);
        for i in 0..chunks {
            env::storage_remove(&chunk_key(i));
        }
        let p = env::promise_batch_create(&env::current_account_id());
        env::promise_batch_action_deploy_global_contract(p, &code);
    }

    /// Deploys chunks 0..chunks as this account's own code if they hash to `code_hash`, after
    /// removing them (so the account keeps no key of this contract's).
    pub fn install(#[serializer(borsh)] chunks: u32, #[serializer(borsh)] code_hash: [u8; 32]) {
        only_self();
        let code = assemble(chunks, &code_hash);
        for i in 0..chunks {
            env::storage_remove(&chunk_key(i));
        }
        let p = env::promise_batch_create(&env::current_account_id());
        env::promise_batch_action_deploy_contract(p, &code);
    }
}
