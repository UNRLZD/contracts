//! TEST ONLY: the slice of Plach (dex.intear.near) needed for the stuck-output scenario:
//! NEP-141 deposits credit an inner balance (msg = account to credit, simulating output
//! re-credited after a failed Withdraw), and `withdraw` has Plach's exact signature.
//! v1.7 (WP3, Plach as Chain leg 2): a msg `{"operations": [...]}` runs the operations the trading
//! account builds (SwapSimple with `ExactIn` / `OutputOfLastIn` and a `constraint`, then `Withdraw`
//! `Full{at_least}` to the sender) at fixed per-pair rates (`set_rate`), paying out of the mock's own
//! balance of the output token; any shortfall panics, so the token's resolve refunds the whole input.
use near_sdk::json_types::U128;
use near_sdk::serde::{Deserialize, Serialize};
use near_sdk::store::LookupMap;
use near_sdk::{env, near, AccountId, Gas, NearToken, PanicOnDefault, Promise, PromiseOrValue};

#[derive(Serialize, Deserialize)]
#[serde(crate = "near_sdk::serde")]
pub enum DirectWithdrawAmount {
    Full { at_least: Option<U128> },
    Exact(U128),
}

#[near(contract_state)]
#[derive(PanicOnDefault)]
pub struct MockPlach {
    balances: LookupMap<String, u128>, // "<account>|<asset_id>"
}

/// v1.7 (WP3): rates "<asset_in>|<asset_out>" -> (num, den), outside the state struct (its layout unchanged).
fn rate_key(a: &str, b: &str) -> Vec<u8> {
    format!("rate:{a}|{b}").into_bytes()
}

/// W35 (the Plach late-NEAR row, tests/tests/v170_output_storage.rs `W31Sell::NativeLate`): the receipts a native
/// `near` Withdraw waits behind (`set_native_delay`); absent (every other suite) = 0, paid at once.
const NATIVE_DELAY: &[u8] = b"native_delay";

/// W35: `pay_near_later(to, amount, left)` on this mock, the next receipt of a deferred native payout.
fn pay_later(to: &AccountId, amount: u128, left: u8) {
    let args = near_sdk::serde_json::json!({"to": to, "amount": amount.to_string(), "left": left});
    Promise::new(env::current_account_id())
        .function_call(
            "pay_near_later",
            args.to_string().into_bytes(),
            NearToken::from_yoctonear(0),
            Gas::from_tgas(5 + 5 * u64::from(left)),
        )
        .detach();
}

fn u(v: &near_sdk::serde_json::Value) -> u128 {
    v.as_str().and_then(|s| s.parse().ok()).unwrap_or_else(|| env::panic_str("amount"))
}

#[near]
impl MockPlach {
    #[init]
    pub fn new() -> Self {
        Self { balances: LookupMap::new(b"b") }
    }

    /// v1.7 (WP3): `out` of `asset_out` per `per` of `asset_in` (Plach asset ids).
    pub fn set_rate(&mut self, asset_in: String, asset_out: String, out: U128, per: U128) {
        let v = [out.0.to_le_bytes(), per.0.to_le_bytes()].concat();
        env::storage_write(&rate_key(&asset_in, &asset_out), &v);
    }

    pub fn ft_on_transfer(
        &mut self,
        sender_id: AccountId,
        amount: U128,
        msg: String,
    ) -> PromiseOrValue<U128> {
        if msg.starts_with('{') {
            let asset_in = format!("nep141:{}", env::predecessor_account_id());
            self.operations(&sender_id, &asset_in, amount.0, &msg);
            return PromiseOrValue::Value(U128(0));
        }
        let who = if msg.is_empty() { sender_id.to_string() } else { msg };
        let key = format!("{who}|nep141:{}", env::predecessor_account_id());
        let b = self.balances.get(&key).copied().unwrap_or(0);
        self.balances.insert(key, b + amount.0);
        PromiseOrValue::Value(U128(0))
    }

    /// TEST ONLY (v1.4.3 ORDER-001 regression): a HOSTILE `deposit_near` that keeps the NEAR
    /// and reports "0" used (the real Plach returns `()`, and refunds only by failing).
    /// W25 (card queue-contract, the Plach 265 buy rows): when a test set a `near` rate for the first swap's output
    /// (`set_rate("near", ..)`), it runs the operations over the attached NEAR as Plach does instead; no other suite
    /// sets a `near` rate, so theirs stays hostile.
    #[payable]
    pub fn deposit_near(&mut self, operations: Option<near_sdk::serde_json::Value>) -> U128 {
        let Some(ops) = operations else { return U128(0) };
        let out = ops["operations"][0]["SwapSimple"]["asset_out"].as_str().unwrap_or_default();
        if !env::storage_has_key(&rate_key("near", out)) {
            return U128(0);
        }
        let deposit = env::attached_deposit().as_yoctonear();
        self.operations(&env::predecessor_account_id(), "near", deposit, &ops.to_string());
        U128(deposit)
    }

    /// The operations of one call, in order, over the deposit `amount` of `asset_in` (the caller's token, or `near`
    /// for `deposit_near`; a sandboxed call: only this deposit and what its swaps produce are spent).
    fn operations(&mut self, sender: &AccountId, asset_in: &str, amount: u128, msg: &str) {
        let v: near_sdk::serde_json::Value =
            near_sdk::serde_json::from_str(msg).unwrap_or_else(|_| env::panic_str("msg"));
        let mut inner: std::collections::HashMap<String, u128> = Default::default();
        inner.insert(asset_in.to_string(), amount);
        let mut last = 0u128;
        for op in v["operations"].as_array().unwrap_or_else(|| env::panic_str("operations")) {
            if let Some(s) = op.get("SwapSimple") {
                let (ain, aout) = (s["asset_in"].as_str().unwrap(), s["asset_out"].as_str().unwrap());
                let x =
                    if s["amount"] == "OutputOfLastIn" { last } else { u(&s["amount"]["Amount"]["ExactIn"]) };
                let have = inner.get(ain).copied().unwrap_or(0);
                assert!(have >= x, "Not enough balance");
                inner.insert(ain.to_string(), have - x);
                let r = env::storage_read(&rate_key(ain, aout))
                    .unwrap_or_else(|| env::panic_str("Invalid asset in"));
                let (n, d) = (
                    u128::from_le_bytes(r[..16].try_into().unwrap()),
                    u128::from_le_bytes(r[16..].try_into().unwrap()),
                );
                let out = x * n / d;
                if !s["constraint"].is_null() {
                    assert!(out >= u(&s["constraint"]), "Constraint not met");
                }
                *inner.entry(aout.to_string()).or_insert(0) += out;
                last = out;
            } else if let Some(w) = op.get("Withdraw") {
                let a = w["asset_id"].as_str().unwrap();
                let have = inner.remove(a).unwrap_or(0);
                let least =
                    w["amount"]["Full"]["at_least"].as_str().map_or(0, |x| x.parse::<u128>().unwrap());
                assert!(have >= least, "at_least");
                assert!(w["to"].is_null(), "to");
                // W31 (the Plach sell rows): a `near` Withdraw pays native NEAR, as Plach does (every router sell
                // ends `SwapSimple -> near, Withdraw near`: packages/trade/fixtures/router/contract_plach_sell.json)
                if a == "near" {
                    // W35: `set_native_delay(n)` sends it from the n-th self-call receipt instead
                    match env::storage_read(NATIVE_DELAY).map_or(0, |v| v[0]) {
                        0 => Promise::new(sender.clone()).transfer(NearToken::from_yoctonear(have)).detach(),
                        n => pay_later(sender, have, n),
                    }
                    continue;
                }
                let token: AccountId = a.strip_prefix("nep141:").expect("nep141 only").parse().unwrap();
                Promise::new(token)
                    .function_call(
                        "ft_transfer",
                        format!("{{\"receiver_id\":\"{sender}\",\"amount\":\"{have}\"}}").into_bytes(),
                        NearToken::from_yoctonear(1),
                        Gas::from_tgas(10),
                    )
                    .detach();
            }
        }
    }

    /// W35: a native `near` Withdraw pays from its `receipts`-th self-call (`pay_near_later`, one receipt each), so
    /// a trading account's settle runs before the NEAR lands, as a later payout would; 0 pays it at once.
    pub fn set_native_delay(&mut self, receipts: u8) {
        env::storage_write(NATIVE_DELAY, &[receipts]);
    }

    /// W35: one receipt of a deferred native payout; the last (`left` 1) sends the transfer.
    #[private]
    pub fn pay_near_later(&mut self, to: AccountId, amount: U128, left: u8) {
        if left <= 1 {
            Promise::new(to).transfer(NearToken::from_yoctonear(amount.0)).detach();
        } else {
            pay_later(&to, amount.0, left - 1);
        }
    }

    /// C70-85 (the largest fire shapes, tests/tests/v170_output_storage.rs): Plach's `register_assets{asset_ids}`
    /// (1 yocto), accepted; the mock's balances need no registration.
    #[payable]
    pub fn register_assets(&mut self, asset_ids: Vec<String>) {
        assert_eq!(env::attached_deposit(), NearToken::from_yoctonear(1), "one yocto");
        assert!(!asset_ids.is_empty(), "asset_ids");
    }

    /// W31: Plach's NEP-145 `storage_deposit` (a router route's `dex.intear.near storage_deposit`, the account's first
    /// Plach trade: packages/trade/fixtures/router/contract_plach_sell.json), accepted and kept; the mock's balances
    /// need no storage.
    #[payable]
    pub fn storage_deposit(
        &mut self,
        account_id: Option<AccountId>,
        registration_only: Option<bool>,
    ) -> near_sdk::serde_json::Value {
        let _ = (account_id, registration_only);
        let d = env::attached_deposit().as_yoctonear().to_string();
        near_sdk::serde_json::json!({"total": d, "available": "0"})
    }

    pub fn balance_of(&self, account_id: AccountId, asset_id: String) -> U128 {
        U128(self.balances.get(&format!("{account_id}|{asset_id}")).copied().unwrap_or(0))
    }

    #[payable]
    pub fn withdraw(
        &mut self,
        asset_id: String,
        amount: DirectWithdrawAmount,
        withdraw_to: Option<AccountId>,
    ) {
        assert_eq!(env::attached_deposit(), NearToken::from_yoctonear(1), "one yocto");
        let from = env::predecessor_account_id();
        let key = format!("{from}|{asset_id}");
        let bal = self.balances.get(&key).copied().unwrap_or(0);
        let amt = match amount {
            DirectWithdrawAmount::Full { at_least } => {
                assert!(bal >= at_least.map_or(0, |a| a.0), "at_least");
                bal
            }
            DirectWithdrawAmount::Exact(x) => x.0,
        };
        assert!(amt <= bal, "insufficient");
        self.balances.insert(key, bal - amt);
        let token: AccountId = asset_id.strip_prefix("nep141:").expect("nep141 only").parse().unwrap();
        let to = withdraw_to.unwrap_or(from);
        Promise::new(token)
            .function_call(
                "ft_transfer",
                format!("{{\"receiver_id\":\"{to}\",\"amount\":\"{amt}\"}}").into_bytes(),
                NearToken::from_yoctonear(1),
                Gas::from_tgas(10),
            )
            .detach();
    }
}
