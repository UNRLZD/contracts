//! v1.7 (WP6, O-01; plan §2.6 O-01, §5.3, §3.5 m11, §5.8 RI4): `Op::UpdateOrder`, a 24/7 order
//! edited in place by the device: cancel + place without the double-order and gap windows. It adds
//! no power (the device can already cancel and place) and moves nothing.
//! - Device only: an `execute` op (a fire's `check_order_op` and a continuation refuse it,
//!   `E_ORDER_OPS`); every op of such an execute is an `UpdateOrder` (<= MAX_OPS, one order each).
//! - Refused while the order is pending (`E_ORDER_PENDING`): a later fire uses the new terms.
//! - It carries the `amount_in` the device read: a reduce or rebase that landed since changed it,
//!   so the update is refused `E_ORDER_CHANGED` (order-rebase-reduce.md §4 P3); the app re-reads.
//! - Editable: `min_out`, `trigger_meta`, `expires_at_ns`, `max_out`, a Chain order's
//!   `via.min_mid` / `via.max_mid`, and (C70-28, NL-10) `dexes`: `["*"]` = a snapshot of the venues
//!   `place_order` would accept for this order now (the effective table's rows and the order's own
//!   tokens, each on for a new order), or an explicit list of 1..=MAX_ORDER_DEXES. Never `token_in`,
//!   `token_out`, `amount_in`, `via.q` or the legs (a Chain order's legs stay in its `dexes`). Only
//!   the fields it changes are checked (m11: an order placed under a higher limit stays editable),
//!   each by the rule `place_order` applies to it. An expiry is any time after now, or never
//!   (`u64::MAX`): T15's ceiling is removed.
//! - C70-28: every update is a new revision (+1); a fire decided on the old one is refused.
use crate::*;

/// New floor/ceiling bounds for one stored middle on an existing Route order (`Op::UpdateOrder`).
#[derive(Deserialize, Clone, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteMidUpdate {
    pub min_mid: U128,
    pub max_mid: U128,
}

/// Replacement edge for a stored Route order (`Op::UpdateOrder`), where `venues` is `["*"]` or ids.
#[derive(Deserialize, Clone, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct RouteEdgeUpdate {
    pub layer: u8,
    pub from: u8,
    pub to: u8,
    pub venues: Vec<String>,
    #[serde(default)]
    pub rate: Option<chain::ChainRate>,
}

/// The edit: `order_id`, the stored `amount_in` the device read, and at least one new value.
#[derive(Deserialize, Clone, Debug)]
#[cfg_attr(test, derive(Serialize))]
#[serde(crate = "near_sdk::serde", deny_unknown_fields)]
pub struct OrderUpdate {
    pub order_id: U64,
    pub amount_in: U128,
    #[serde(default)]
    pub min_out: Option<U128>,
    #[serde(default)]
    pub trigger_meta: Option<String>,
    #[serde(default)]
    pub expires_at_ns: Option<U64>,
    #[serde(default)]
    pub max_out: Option<U128>,
    #[serde(default)]
    pub min_mid: Option<U128>,
    #[serde(default)]
    pub max_mid: Option<U128>,
    /// C70-28 (NL-10): `["*"]` or explicit venue ids (strings, so `"*"` parses).
    #[serde(default)]
    pub dexes: Option<Vec<String>>,
    /// Slice C (§6.2): per-layer `[min_mid, max_mid]` updates matching the Route order's stored middles.
    #[serde(default)]
    pub route_mids: Option<Vec<Vec<RouteMidUpdate>>>,
    /// Slice C (§6.2): replacement edges for the Route order (`Order.dexes` rewritten as their union <= 8).
    #[serde(default)]
    pub route_edges: Option<Vec<RouteEdgeUpdate>>,
}

impl OrderUpdate {
    fn is_empty(&self) -> bool {
        self.min_out.is_none()
            && self.trigger_meta.is_none()
            && self.expires_at_ns.is_none()
            && self.max_out.is_none()
            && self.min_mid.is_none()
            && self.max_mid.is_none()
            && self.dexes.is_none()
            && self.route_mids.is_none()
            && self.route_edges.is_none()
    }
}

impl TradingAccount {
    /// One `UpdateOrder` (the `execute` path: the device check, the expiry and dedupe of the
    /// execute and its gas charge come first). Writes the order and its side records, then
    /// `order_updated{order_id}`. The limits are read from the effective config only when a field
    /// they bind changes.
    pub(crate) fn update_order(&mut self, u: OrderUpdate, now: u64) {
        let id = u.order_id.0;
        let mut o = load_order(id).unwrap_or_else(|| fail("E_NO_ORDER"));
        if o.pending {
            fail("E_ORDER_PENDING");
        }
        if o.amount_in != u.amount_in {
            fail("E_ORDER_CHANGED");
        }
        if u.is_empty() {
            fail("E_BAD_OP");
        }
        let ro = chain::load_order_route(id);
        if (u.dexes.is_some() && ro.is_some())
            || ((u.route_mids.is_some() || u.route_edges.is_some()) && ro.is_none())
        {
            fail("E_BAD_ORDER");
        }
        let d = (u.trigger_meta.is_some() || u.dexes.is_some() || u.route_edges.is_some())
            .then(|| self.dispatch(now));
        let lim = || d.as_ref().unwrap_or_else(|| fail("E_STATE"));
        if let Some(m) = u.min_out {
            if m.0 == 0 {
                fail("E_BAD_ORDER");
            }
            o.min_out = m;
        }
        if let Some(t) = u.trigger_meta {
            if t.len() > lim().max_trigger_meta() {
                fail("E_BAD_ORDER");
            }
            o.trigger_meta = t;
        }
        // T15 removed (WP6): any expiry after now, or never (u64::MAX)
        if let Some(e) = u.expires_at_ns {
            if now >= e.0 {
                fail("E_EXPIRED");
            }
            o.expires_at_ns = e;
            // the order index carries the expiry (pruning and the live count read it)
            let mut index = order_index();
            if let Some(x) = index.iter_mut().find(|(i, _)| *i == id) {
                x.1 = e.0;
            }
            set_order_index(&index);
        }
        // AUDIT-T0: a stored (or new) max_out stays >= the order's min_out
        let max_out = u.max_out.or_else(|| venues::order_terms::load(id));
        if max_out.is_some_and(|m| m.0 < o.min_out.0) {
            fail("E_BAD_ORDER");
        }
        if let Some(m) = u.max_out {
            venues::order_terms::save(id, m);
        }
        // a Chain order's leg-1 bounds (V16-01: min_mid > 0, max_mid >= min_mid); a plain order (a
        // rebased one included) has none to edit
        if u.min_mid.is_some() || u.max_mid.is_some() {
            let mut v = chain::load_via(id).unwrap_or_else(|| fail("E_BAD_ORDER"));
            v.min_mid = u.min_mid.unwrap_or(v.min_mid);
            v.max_mid = u.max_mid.unwrap_or(v.max_mid);
            if v.min_mid.0 == 0 || v.max_mid.0 < v.min_mid.0 {
                fail("E_BAD_ORDER");
            }
            chain::save_via(id, &v);
        }
        // NL-10: the venues, each by place_order's rule; a Chain order's legs stay listed
        if let Some(x) = u.dexes {
            let d = lim();
            let dexes: Vec<AccountId> = if x == ["*"] {
                // W2b: the rule over the rows the page indices carry, 9 reads and no row per id
                wildcard(&d.snapshot(), &o.token_in, &o.token_out)
            } else {
                if x.len() > MAX_ORDER_DEXES {
                    fail("E_BAD_ORDER");
                }
                let l: Vec<AccountId> =
                    x.iter().map(|v| v.parse().unwrap_or_else(|_| fail("E_BAD_ORDER"))).collect();
                if l.iter().any(|v| !order_dex(d, v)) {
                    fail("E_BAD_DEX");
                }
                for v in l.iter() {
                    d.venue(v.as_str(), platform::dispatch::Use::order(false));
                }
                l
            };
            if dexes.is_empty() {
                fail("E_BAD_ORDER");
            }
            if let Some(v) = chain::load_via(id) {
                ok(chain::check_via(&v, &o.token_in, &o.token_out, &dexes, &env::current_account_id()));
            }
            o.dexes = dexes;
        }
        if u.route_mids.is_some() || u.route_edges.is_some() {
            let mut view = ro.as_ref().unwrap_or_else(|| fail("E_BAD_ORDER")).to_view(&o.dexes);
            if let Some(mids) = u.route_mids {
                if mids.len() != view.mids.len() {
                    fail("E_BAD_ORDER");
                }
                for (vl, ul) in view.mids.iter_mut().zip(mids) {
                    if vl.len() != ul.len() {
                        fail("E_BAD_ORDER");
                    }
                    for (vm, um) in vl.iter_mut().zip(ul) {
                        if um.min_mid.0 == 0 || um.max_mid.0 < um.min_mid.0 {
                            fail("E_BAD_ORDER");
                        }
                        (vm.min_mid, vm.max_mid) = (um.min_mid, um.max_mid);
                    }
                }
            }
            if let Some(edges_in) = u.route_edges {
                if edges_in.len() > chain::route::MAX_ROUTE_EDGES {
                    fail(chain::route::E_ROUTE_SHAPE);
                }
                let d = lim();
                let flat_mids: Vec<&AccountId> =
                    view.mids.iter().flat_map(|layer| layer.iter().map(|m| &m.token)).collect();
                let mut edges = Vec::with_capacity(edges_in.len());
                let mut cand: Vec<AccountId> = vec![];
                for e in edges_in {
                    let venues: Vec<AccountId> = if e.venues == ["*"] {
                        let from_tok = if e.from == 0 {
                            &o.token_in
                        } else {
                            flat_mids
                                .get(usize::from(e.from) - 1)
                                .copied()
                                .unwrap_or_else(|| fail(chain::route::E_ROUTE_SHAPE))
                        };
                        let to_tok = if e.to == 0 {
                            &o.token_out
                        } else {
                            flat_mids
                                .get(usize::from(e.to) - 1)
                                .copied()
                                .unwrap_or_else(|| fail(chain::route::E_ROUTE_SHAPE))
                        };
                        wildcard_route(d, from_tok, to_tok, &cand)
                    } else {
                        if e.venues.len() > MAX_ORDER_DEXES {
                            fail("E_BAD_ORDER");
                        }
                        let l: Vec<AccountId> =
                            e.venues.iter().map(|v| v.parse().unwrap_or_else(|_| fail("E_BAD_ORDER"))).collect();
                        if l.iter().any(|v| !order_dex(d, v)) {
                            fail("E_BAD_DEX");
                        }
                        for v in &l {
                            d.venue(v.as_str(), platform::dispatch::Use::order(true));
                        }
                        l
                    };
                    for v in &venues {
                        if !cand.contains(v) {
                            cand.push(v.clone());
                        }
                    }
                    edges.push(chain::route::RouteEdge {
                        layer: e.layer,
                        from: e.from,
                        to: e.to,
                        venues,
                        rate: e.rate,
                    });
                }
                view.edges = edges;
                o.dexes = ok(chain::route::check_route_class(
                    &view,
                    &o.token_in,
                    &o.token_out,
                    &cand,
                    d,
                    &self.wrap,
                    &env::current_account_id(),
                ));
            } else {
                ok(chain::route::check_route_class(
                    &view,
                    &o.token_in,
                    &o.token_out,
                    &o.dexes,
                    &self.dex_allowlist,
                    &self.wrap,
                    &env::current_account_id(),
                ));
            }
            chain::save_order_route(id, &chain::route::RouteClass::from_checked(&view, &o.dexes));
        }
        save_order(id, &o);
        fires::revise(id);
        let mut rf = fires::Rf::load(id);
        if rf.unproven != 0 {
            rf.unproven = 0;
            rf.save(id);
        }
        order_event("order_updated", id);
    }
}

/// `["*"]` (C70-28, Q-C ruled S): a snapshot of the venues `place_order` would accept for an order of these tokens
/// now: the table's rows, then the two tokens, each kept when `order_dex` and `check(Use::order)` pass. W5: each
/// venue is resolved once (`Dispatch::resolve`'s per-call memo), whichever of the checks asks.
pub(crate) fn wildcard(
    d: &platform::dispatch::Dispatch,
    token_in: &AccountId,
    token_out: &AccountId,
) -> Vec<AccountId> {
    let use_ = platform::dispatch::Use::order(false);
    let on = |v: &AccountId| order_dex(d, v) && d.check(v.as_str(), use_).is_ok();
    // the listed ids are distinct: base ids (the factory refuses a repeated id, 1.3.0 and 1.4.0 `check_allowlist`),
    // then overlay ids, one `vr<id>` record each, none at a base id (`Dispatch::overlay` returns no row for an id the
    // base holds, so `kept` and `enumerate` never list it), so only the two tokens are compared to the list
    let mut s: Vec<AccountId> = vec![];
    for r in d.enumerate() {
        let Ok(v) = r.id.parse::<AccountId>() else {
            continue;
        };
        // W2c ruling 6: an exact overlay row of the table is the one row its id resolves to (`Dispatch::kept`), so
        // `order_dex` and `check` read that row (`One`) instead of resolving the id again; any other row as ever
        let kept = if r.overlay() && !r.by_label() {
            order_dex(&platform::dispatch::One::of(&r, &v), &v) && r.off_for(use_).is_none()
        } else {
            on(&v)
        };
        if kept {
            s.push(v);
        }
    }
    for v in [token_in, token_out] {
        if !s.contains(v) && on(v) {
            s.push(v.clone());
        }
    }
    s
}

fn wildcard_route(
    d: &platform::dispatch::Dispatch,
    from_token: &AccountId,
    to_token: &AccountId,
    existing: &[AccountId],
) -> Vec<AccountId> {
    let use_ = platform::dispatch::Use::order(true);
    let mut all: Vec<AccountId> = wildcard(&d.snapshot(), from_token, to_token)
        .into_iter()
        .filter(|v| d.check(v.as_str(), use_).is_ok() && chain::chain_venue_ok(d, v))
        .collect();
    // UNR-E-32: prioritize already-selected venues (no extra bitmask slots) and cap total union <= MAX_ORDER_DEXES.
    all.sort_by_key(|v| if existing.contains(v) { 0u8 } else { 1u8 });
    let mut room = MAX_ORDER_DEXES.saturating_sub(existing.len());
    let mut out = Vec::new();
    for v in all {
        if existing.contains(&v) {
            out.push(v);
        } else if room > 0 {
            room -= 1;
            out.push(v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::{testing_env, Gas, NearToken};

    #[test]
    fn unr_d_10_update_order_resets_unproven_counter() {
        let near: u128 = 1_000_000_000_000_000_000_000_000;
        let t0: u64 = 1_800_000_000_000_000_000;
        let me: AccountId = "acct.near".parse().unwrap();
        testing_env!(VMContextBuilder::new()
            .current_account_id(me.clone())
            .predecessor_account_id("tt.near".parse().unwrap())
            .signer_account_id("tt.near".parse().unwrap())
            .account_balance(NearToken::from_yoctonear(10 * near))
            .block_timestamp(t0)
            .storage_usage(1_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        let mut c = TradingAccount::init(
            "owner.near".parse().unwrap(),
            FeeConfig { fee_bps: 100, fee_recipient: "fees.near".parse().unwrap() },
            Caps { max_trade_yocto: U128(5 * near), daily_cap_yocto: U128(10 * near) },
            vec![Dex { id: "v2.ref-finance.near".parse().unwrap(), kind: msg::DexKind::RheaClassic }],
            "wrap.near".parse().unwrap(),
            None,
            None,
            None,
        );
        testing_env!(VMContextBuilder::new()
            .current_account_id(me.clone())
            .predecessor_account_id(me.clone())
            .signer_account_id(me)
            .account_balance(NearToken::from_yoctonear(10 * near))
            .block_timestamp(t0 + 1)
            .storage_usage(50_000)
            .prepaid_gas(Gas::from_tgas(300))
            .build());
        let id = c
            .place_order(
                "wrap.near".parse().unwrap(),
                "meme.near".parse().unwrap(),
                U128(near / 10),
                U128(10),
                "{}".into(),
                U64(t0 + 86_400_000_000_000),
                vec!["v2.ref-finance.near".parse().unwrap()],
            )
            .0;
        let mut rf = fires::Rf::load(id);
        rf.nonce = 7;
        rf.unproven = 3;
        rf.save(id);
        c.update_order(
            OrderUpdate {
                order_id: U64(id),
                amount_in: U128(near / 10),
                min_out: Some(U128(12)),
                trigger_meta: None,
                expires_at_ns: None,
                max_out: None,
                min_mid: None,
                max_mid: None,
                dexes: None,
                route_mids: None,
                route_edges: None,
            },
            t0 + 2,
        );
        let after = fires::Rf::load(id);
        assert_eq!(after.unproven, 0, "update_order must reset rf.unproven");
        assert_eq!(after.nonce, 7, "update_order must preserve rf.nonce");
    }
}
