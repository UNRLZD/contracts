//! TEST ONLY (TA 1.7.0 WP1, contracts/tests/tests/v170_fires.rs): one wasm that is both a configurable
//! venue and a NEP-141 token, so a sandbox test can stage what a hostile or partial venue does:
//! - `buy` (a Nearrr / token-held curve shape, payable, any arguments): refunds `refund` NEAR to the
//!   caller and delivers `pay` of `out` (`mode` "transfer": ft_transfer, "call": ft_transfer_call,
//!   "break": `out.set_broken(true)`, else nothing); its result is the delivery's, so the caller's next
//!   step runs after the tokens moved;
//! - `ft_on_transfer` (a raw-swap venue: Plach kind, meme.cooking deposit, a Kelytra deposit): reports
//!   `unused` of the deposit unused and, with `out` set, pays `pay` of it to the sender (a swap's output);
//! - mode "delay" (card queue-contract, C70-42 sandbox ground: docs/contracts/ta-170-route-op.md §8.2 S34): an
//!   `ft_on_transfer` pays `pay` of `out` at once (detached, as "transfer" there), then holds its result, and so the
//!   token's resolve, until `blocks` blocks have passed (`set`'s last argument), by a self-call loop (`delay_wait`,
//!   one receipt a block, each hop forwarding all its unused gas); the last hop reports `unused`. A wait longer than
//!   the hops the venue's gas buys needs the sandbox fast-forwarded while it runs (`delay_until` says it started);
//! - Kelytra's `swap_curve` panics (the refund path), `withdraw` returns `mode == "withdraw_ok"`;
//! - the token side: a standard NEP-141 with open `mint`, whose `ft_balance_of` panics while `broken`;
//! - a Nearrr token's `tax_state` view: absent (the call fails) unless `set_tax_state` stored one (C70-85: a
//!   mainnet Nearrr token answers it, so its registration batched with the view is kept).
use near_contract_standards::fungible_token::{FungibleToken, FungibleTokenCore, FungibleTokenResolver};
use near_contract_standards::storage_management::{StorageBalance, StorageBalanceBounds, StorageManagement};
use near_sdk::json_types::{U128, U64};
use near_sdk::serde_json::json;
use near_sdk::{env, near, AccountId, Gas, GasWeight, NearToken, PanicOnDefault, Promise, PromiseOrValue};

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct Venue {
    token: FungibleToken,
    mode: String,
    out: Option<AccountId>,
    pay: u128,
    unused: u128,
    refund: u128,
    broken: bool,
    tax: Option<String>,
    blocks: u64,
    until: Option<u64>,
}

#[near]
impl Venue {
    #[init]
    pub fn new() -> Self {
        Self {
            token: FungibleToken::new(b"t".to_vec()),
            mode: String::new(),
            out: None,
            pay: 0,
            unused: 0,
            refund: 0,
            broken: false,
            tax: None,
            blocks: 0,
            until: None,
        }
    }

    pub fn mint(&mut self, account_id: AccountId, amount: U128) {
        if !self.token.accounts.contains_key(&account_id) {
            self.token.internal_register_account(&account_id);
        }
        self.token.internal_deposit(&account_id, amount.0);
    }

    /// `blocks`: mode "delay"'s wait (absent: 0, every other mode).
    pub fn set(
        &mut self,
        mode: String,
        out: Option<AccountId>,
        pay: U128,
        unused: U128,
        refund: U128,
        blocks: Option<U64>,
    ) {
        self.mode = mode;
        self.out = out;
        self.pay = pay.0;
        self.unused = unused.0;
        self.refund = refund.0;
        self.blocks = blocks.map_or(0, |b| b.0);
    }

    /// Mode "delay": the block its running loop resolves at (None: no loop running).
    pub fn delay_until(&self) -> Option<u64> {
        self.until
    }

    /// Mode "delay": one hop of the loop; at or past `until` it ends and reports `unused`.
    #[private]
    pub fn delay_wait(&mut self, until: U64) -> PromiseOrValue<U128> {
        if env::block_height() >= until.0 {
            self.until = None;
            return PromiseOrValue::Value(U128(self.unused));
        }
        PromiseOrValue::Promise(Self::hop(until))
    }

    fn hop(until: U64) -> Promise {
        Promise::new(env::current_account_id()).function_call_weight(
            "delay_wait".to_string(),
            json!({"until": until}).to_string().into_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_gas(0),
            GasWeight(1),
        )
    }

    #[payable]
    pub fn set_broken(&mut self, broken: bool) {
        self.broken = broken;
    }

    pub fn set_tax_state(&mut self, state: Option<String>) {
        self.tax = state;
    }

    pub fn tax_state(&self) -> near_sdk::serde_json::Value {
        let s = self.tax.as_deref().unwrap_or_else(|| env::panic_str("mock: no tax_state"));
        near_sdk::serde_json::from_str(s).unwrap_or_else(|_| env::panic_str("mock: bad tax_state"))
    }

    fn deliver(&self, to: &AccountId) -> Option<Promise> {
        let out = self.out.clone()?;
        let (method, args) = match self.mode.as_str() {
            "transfer" | "delay" => {
                ("ft_transfer", json!({"receiver_id": to, "amount": self.pay.to_string()}))
            }
            "call" => {
                ("ft_transfer_call", json!({"receiver_id": to, "amount": self.pay.to_string(), "msg": ""}))
            }
            "break" => ("set_broken", json!({"broken": true})),
            _ => return None,
        };
        Some(Promise::new(out).function_call(
            method.to_string(),
            args.to_string().into_bytes(),
            NearToken::from_yoctonear(1),
            Gas::from_tgas(40),
        ))
    }

    /// Takes any arguments (a Nearrr `{token_id, min_out}`, a token-held curve's `{min_tokens_out}`).
    /// `mode` "break": the delivery is `out.set_broken(true)` (the caller's next balance read fails).
    #[payable]
    pub fn buy(&mut self) -> PromiseOrValue<()> {
        let caller = env::predecessor_account_id();
        if self.refund > 0 {
            Promise::new(caller.clone()).transfer(NearToken::from_yoctonear(self.refund)).detach();
        }
        match self.deliver(&caller) {
            Some(p) => PromiseOrValue::Promise(p),
            None => PromiseOrValue::Value(()),
        }
    }

    pub fn ft_on_transfer(
        &mut self,
        sender_id: AccountId,
        amount: U128,
        msg: String,
    ) -> PromiseOrValue<U128> {
        let _ = (amount, msg);
        if let Some(p) = self.deliver(&sender_id) {
            p.detach();
        }
        if self.mode == "delay" {
            let until = env::block_height() + self.blocks;
            self.until = Some(until);
            return PromiseOrValue::Promise(Self::hop(U64(until)));
        }
        PromiseOrValue::Value(U128(self.unused))
    }

    pub fn swap_curve(&mut self) {
        env::panic_str("mock: swap refused");
    }

    #[payable]
    pub fn withdraw(&mut self, token_id: AccountId, amount: U128) -> bool {
        let _ = (token_id, amount);
        self.mode == "withdraw_ok"
    }

    #[payable]
    pub fn register_balance(&mut self, token_id: AccountId, account_id: AccountId) {
        let _ = (token_id, account_id);
    }
}

#[near]
impl FungibleTokenCore for Venue {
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
        self.token.ft_transfer_call(receiver_id, amount, memo, msg)
    }
    fn ft_total_supply(&self) -> U128 {
        self.token.ft_total_supply()
    }
    fn ft_balance_of(&self, account_id: AccountId) -> U128 {
        if self.broken {
            env::panic_str("mock: broken");
        }
        self.token.ft_balance_of(account_id)
    }
}

#[near]
impl FungibleTokenResolver for Venue {
    #[private]
    fn ft_resolve_transfer(&mut self, sender_id: AccountId, receiver_id: AccountId, amount: U128) -> U128 {
        self.token.ft_resolve_transfer(sender_id, receiver_id, amount).0.into()
    }
}

#[near]
impl StorageManagement for Venue {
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
