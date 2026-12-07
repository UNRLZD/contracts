//! TEST ONLY (queue-contract P3): minimal off-chain route adapter venue for sandbox E2E tests.
//! Parses `{token_out, min_out, recipient, skip_unwrap_near?, referrer?, route}` in `ft_on_transfer`,
//! verifies `pay >= min_out`, and delivers `pay` of `token_out` (or unwrapped native NEAR when
//! `!skip_unwrap_near && token_out == wrap`) to `recipient` before resolving `unused`.
use near_sdk::json_types::U128;
use near_sdk::serde::Deserialize;
use near_sdk::serde_json::{self, json};
use near_sdk::{env, near, AccountId, Gas, NearToken, PanicOnDefault, Promise, PromiseOrValue};

const MAX_ROUTE_LEN: usize = 512;

#[derive(Deserialize)]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
struct AdapterMsg {
    token_out: AccountId,
    min_out: U128,
    recipient: AccountId,
    skip_unwrap_near: Option<bool>,
    #[allow(dead_code)]
    referrer: Option<AccountId>,
    route: String,
}

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct MockAdapter {
    wrap: Option<AccountId>,
    pay_override: Option<u128>,
    unused: u128,
}

#[near]
impl MockAdapter {
    #[init]
    pub fn new(wrap: Option<AccountId>) -> Self {
        Self { wrap, pay_override: None, unused: 0 }
    }

    pub fn set_pay(&mut self, pay: Option<U128>) {
        self.pay_override = pay.map(|x| x.0);
    }

    pub fn set_unused(&mut self, unused: U128) {
        self.unused = unused.0;
    }

    pub fn ft_on_transfer(
        &mut self,
        sender_id: AccountId,
        amount: U128,
        msg: String,
    ) -> PromiseOrValue<U128> {
        let _ = sender_id;
        let m: AdapterMsg = serde_json::from_str(&msg).unwrap_or_else(|_| env::panic_str("mock: bad msg"));
        if m.route.len() > MAX_ROUTE_LEN {
            env::panic_str("mock: route too long");
        }
        let unused = self.unused.min(amount.0);
        if unused == amount.0 {
            return PromiseOrValue::Value(U128(unused));
        }
        let pay = self.pay_override.unwrap_or(m.min_out.0);
        if pay < m.min_out.0 {
            env::panic_str("mock: slippage");
        }
        let unwrap_near = !m.skip_unwrap_near.unwrap_or(false) && self.wrap.as_ref() == Some(&m.token_out);
        let payout = if unwrap_near {
            Promise::new(m.recipient).transfer(NearToken::from_yoctonear(pay))
        } else {
            Promise::new(m.token_out).function_call(
                "ft_transfer".to_string(),
                json!({"receiver_id": m.recipient, "amount": pay.to_string()}).to_string().into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(10),
            )
        };
        PromiseOrValue::Promise(payout.then(
            Self::ext(env::current_account_id()).with_static_gas(Gas::from_tgas(5)).on_paid(U128(unused)),
        ))
    }

    #[private]
    pub fn on_paid(&self, unused: U128) -> U128 {
        if env::promise_result_checked(0, 0).is_err() {
            env::panic_str("mock: payout failed");
        }
        unused
    }
}
