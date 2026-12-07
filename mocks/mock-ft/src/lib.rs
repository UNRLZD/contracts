//! TEST ONLY: standard NEP-141 (near-contract-standards) with open `mint`, and a hold: after `hold_next`, the next
//! `ft_transfer_call`'s result waits in a NEP-516 yield until `release` (oldest first; at most 200 blocks, the protocol's
//! timeout), so a suite holds a caller's settle callback live for as long as it needs, and that callback still runs.
use near_contract_standards::fungible_token::metadata::{
    FungibleTokenMetadata, FungibleTokenMetadataProvider, FT_METADATA_SPEC,
};
use near_contract_standards::fungible_token::FungibleToken;
use near_contract_standards::fungible_token::{FungibleTokenCore, FungibleTokenResolver};
use near_contract_standards::storage_management::{StorageBalance, StorageBalanceBounds, StorageManagement};
use near_sdk::json_types::U128;
use near_sdk::{
    env, near, AccountId, CryptoHash, Gas, GasWeight, NearToken, PanicOnDefault, Promise, PromiseOrValue,
};

/// Raw keys, so the contract's state keeps its shape.
const K_HOLD_NEXT: &[u8] = b"hold_next";
const K_HELD: &[u8] = b"held";
const YIELD_ID: usize = 32;

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct Token {
    token: FungibleToken,
}

#[near]
impl Token {
    #[init]
    pub fn new() -> Self {
        Self { token: FungibleToken::new(b"t".to_vec()) }
    }

    pub fn mint(&mut self, account_id: AccountId, amount: U128) {
        if !self.token.accounts.contains_key(&account_id) {
            self.token.internal_register_account(&account_id);
        }
        self.token.internal_deposit(&account_id, amount.0);
    }

    pub fn hold_next(&mut self) {
        env::storage_write(K_HOLD_NEXT, b"1");
    }

    /// How many results wait for `release`.
    pub fn held(&self) -> u32 {
        (env::storage_read(K_HELD).unwrap_or_default().len() / YIELD_ID) as u32
    }

    /// The oldest held result goes on.
    pub fn release(&mut self) {
        let ids = env::storage_read(K_HELD).unwrap_or_default();
        let (id, rest) = ids.split_at(YIELD_ID);
        let id: CryptoHash = id.try_into().expect("a yield id");
        assert!(env::promise_yield_resume(&id, []), "the yield timed out");
        env::storage_write(K_HELD, rest);
    }

    /// After the transfer's resolve: its result waits.
    #[private]
    pub fn hold(&mut self) {
        let used = env::promise_result_checked(0, 64).expect("the resolve's result");
        let args = format!("{{\"used\":{}}}", String::from_utf8(used).expect("json"));
        let p = env::promise_yield_create("held_done", args, Gas::from_tgas(2), GasWeight(0), 0);
        let id = env::read_register(0).expect("a yield id");
        let mut ids = env::storage_read(K_HELD).unwrap_or_default();
        ids.extend_from_slice(&id);
        env::storage_write(K_HELD, &ids);
        env::promise_return(p);
    }

    #[private]
    pub fn held_done(&mut self, used: U128) -> U128 {
        used
    }
}

#[near]
impl FungibleTokenCore for Token {
    #[payable]
    fn ft_transfer(&mut self, receiver_id: AccountId, amount: U128, memo: Option<String>) {
        self.token.ft_transfer(receiver_id, amount, memo)
    }
    #[payable]
    fn ft_transfer_call(
        &mut self,
        receiver_id: AccountId,
        amount: U128,
        memo: Option<String>,
        msg: String,
    ) -> PromiseOrValue<U128> {
        match self.token.ft_transfer_call(receiver_id, amount, memo, msg) {
            PromiseOrValue::Promise(p) if env::storage_remove(K_HOLD_NEXT) => {
                PromiseOrValue::Promise(p.then(Promise::new(env::current_account_id()).function_call(
                    "hold",
                    vec![],
                    NearToken::from_yoctonear(0),
                    Gas::from_tgas(5),
                )))
            }
            r => r,
        }
    }
    fn ft_total_supply(&self) -> U128 {
        self.token.ft_total_supply()
    }
    fn ft_balance_of(&self, account_id: AccountId) -> U128 {
        self.token.ft_balance_of(account_id)
    }
}

#[near]
impl FungibleTokenResolver for Token {
    #[private]
    fn ft_resolve_transfer(&mut self, sender_id: AccountId, receiver_id: AccountId, amount: U128) -> U128 {
        self.token.ft_resolve_transfer(sender_id, receiver_id, amount).0.into()
    }
}

#[near]
impl StorageManagement for Token {
    #[payable]
    fn storage_deposit(
        &mut self,
        account_id: Option<AccountId>,
        registration_only: Option<bool>,
    ) -> StorageBalance {
        self.token.storage_deposit(account_id, registration_only)
    }
    #[payable]
    fn storage_withdraw(&mut self, amount: Option<NearToken>) -> StorageBalance {
        self.token.storage_withdraw(amount)
    }
    #[payable]
    fn storage_unregister(&mut self, force: Option<bool>) -> bool {
        self.token.storage_unregister(force)
    }
    fn storage_balance_bounds(&self) -> StorageBalanceBounds {
        self.token.storage_balance_bounds()
    }
    fn storage_balance_of(&self, account_id: AccountId) -> Option<StorageBalance> {
        self.token.storage_balance_of(account_id)
    }
}

#[near]
impl FungibleTokenMetadataProvider for Token {
    fn ft_metadata(&self) -> FungibleTokenMetadata {
        FungibleTokenMetadata {
            spec: FT_METADATA_SPEC.to_string(),
            name: "Meme".into(),
            symbol: "MEME".into(),
            icon: None,
            reference: None,
            reference_hash: None,
            decimals: 18,
        }
    }
}
