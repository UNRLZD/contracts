//! v1.7 (WP3; plan A-04, O-04, §5.5 FR7/FR17; checklist docs/money-flows/order-rebase-reduce.md §2a-§2b): a 24/7
//! Chain order whose fire ends holding Q is rebased, never consumed. Side records (raw keys, plan §5.7, the f03
//! table): `rb` + order id = the rebase (`Rebased`), `rr` + order id = the order's per-unit leg-2 floor (`ChainRate`).
//! Both leave with their order (`drop_orders`).
use super::exec::{ChainSt, RouteSt};
use super::route::{self, RouteClass, RouteClassIn, RouteEdge, RouteMid};
use super::{load_route, route_event, OrderVia};
use crate::{Order, TradingAccount};
use near_sdk::borsh::{self, BorshDeserialize, BorshSerialize};
use near_sdk::json_types::{U128, U64};
#[cfg(test)]
use near_sdk::serde::Deserialize;
use near_sdk::serde::Serialize;
use near_sdk::{env, near, AccountId};

const K_REBASED: &[u8] = b"rb";
const K_RATE: &[u8] = b"rr";

/// `rb`: the order is a rebased Chain order (plain now). The relayer fires it as any order (C70-57: every
/// order is relayer-fireable, so the record no longer carries `relayer_ok`), with no further weekly charge
/// (A-04). `held_rid`: the Held route that records the same Q (the app's Convert cancels this order first, FR7).
#[derive(
    near_sdk::borsh::BorshSerialize, near_sdk::borsh::BorshDeserialize, Serialize, Clone, Debug, PartialEq,
)]
#[borsh(crate = "near_sdk::borsh")]
#[cfg_attr(test, derive(Deserialize))]
#[serde(crate = "near_sdk::serde")]
pub struct Rebased {
    pub reason: String,
    pub held_rid: String,
    /// The order it came from (itself when rebased in place).
    pub from: U64,
}

/// O-04 (`rr`): a Chain order's floor on leg 2's own input: at least `out` of the final token per `per` of
/// Q. A fire whose leg 2 minimum is below ⌈credited × out / per⌉ holds Q and the order rebases.
#[near(serializers = [borsh, json])]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ChainRate {
    pub out: U128,
    pub per: U128,
}

impl ChainRate {
    pub fn valid(&self) -> bool {
        self.out.0 > 0 && self.per.0 > 0
    }

    /// ⌈amount × out / per⌉: the least leg 2 may promise for `amount` of Q.
    pub fn min_for(&self, amount: u128) -> u128 {
        mul_div_ceil(amount, self.out.0, self.per.0)
    }
}

fn key(prefix: &[u8], id: u64) -> Vec<u8> {
    [prefix, &id.to_le_bytes()].concat()
}

fn read<T: BorshDeserialize>(k: &[u8]) -> Option<T> {
    env::storage_read(k).map(|b| borsh::from_slice(&b).unwrap_or_else(|_| env::panic_str("E_STATE")))
}

fn write<T: BorshSerialize>(k: &[u8], v: &T) {
    env::storage_write(k, &borsh::to_vec(v).unwrap_or_else(|_| env::panic_str("E_STATE")));
}

pub fn load_rebased(id: u64) -> Option<Rebased> {
    read(&key(K_REBASED, id))
}

pub fn load_rate(id: u64) -> Option<ChainRate> {
    read(&key(K_RATE, id))
}

pub fn save_rate(id: u64, r: &ChainRate) {
    write(&key(K_RATE, id), r);
}

/// An order's WP3 side records leave with it.
pub fn drop_side(id: u64) {
    drop_rebased(id);
    env::storage_remove(&key(K_RATE, id));
}

pub fn drop_rebased(id: u64) {
    env::storage_remove(&key(K_REBASED, id));
}

/// ⌈a × b / c⌉ with a 256-bit product (0 when c is 0); u128::MAX when the quotient doesn't fit (a bound is
/// never truncated to a smaller one).
pub fn mul_div_ceil(a: u128, b: u128, c: u128) -> u128 {
    if c == 0 {
        return 0;
    }
    let p = wide(a, b);
    if p.0 >= c {
        return u128::MAX;
    }
    let f = crate::policy::mul_div(a, b, c);
    if p == wide(f, c) {
        f
    } else {
        f.saturating_add(1)
    }
}

pub(crate) fn wide(a: u128, b: u128) -> (u128, u128) {
    let m = u128::from(u64::MAX);
    let (a1, a0, b1, b0) = (a >> 64, a & m, b >> 64, b & m);
    let (lo, mid1, mid2, hi) = (a0 * b0, a1 * b0, a0 * b1, a1 * b1);
    let (mid, c1) = mid1.overflowing_add(mid2);
    let (lo2, c2) = lo.overflowing_add(mid << 64);
    let hi2 = hi + (mid >> 64) + (u128::from(c1) << 64) + u128::from(c2);
    (hi2, lo2)
}

/// The rebased terms (checklist §2a rule 3): `min_out` = max(⌈o.min_out × h / delta⌉, ⌈rate × h⌉), so neither
/// user bound is ever lowered; never 0 while `h` and `o.min_out` are not.
pub fn rebased_min(o_min: u128, h: u128, delta: u128, rate: Option<ChainRate>) -> u128 {
    let pro = mul_div_ceil(o_min, h, delta.max(h).max(1));
    rate.map_or(pro, |r| pro.max(r.min_for(h)))
}

fn rebase_event(name: &str, data: String) {
    route_event(name, &data);
}

impl TradingAccount {
    /// A-04 (UNR-C-03): an order fire's Chain ended holding `h` of Q (`reason`: `leg2_failed`, `below_mid`,
    /// `below_rate`, `venue_off`, `leg2_invalid`, `not_delivered`). The order becomes a plain order on that Q:
    /// `{token_in: Q, amount_in: h, token_out, min_out: rebased_min, dexes: [via.leg2_dex]}`, `via` / `rr` / `om`
    /// dropped, `rb` written, `order_rebased`. In place (same id, same expiry) when leg 1 used the whole order;
    /// a leg-1 partial (O-03: its original id keeps the rest of the token) rebases into a NEW id, or, with the
    /// order table full, the Q stays Held (`order_rebase_skipped{orders_full}`, FR17). Nothing to rebase (`h` 0)
    /// or an order that is gone (cancelled while pending, R2-09: never re-created) changes no order.
    /// Returns (the route id the Held record goes under, whether the original order was rewritten in place).
    pub(crate) fn rebase_order(&mut self, st: &ChainSt, h: u128, reason: &str) -> (String, bool) {
        let rid = st.rid.clone();
        let Some(id) = st.settle.order_id.map(|x| x.0) else {
            return (rid, false);
        };
        let Some(o) = crate::load_order(id) else {
            return (rid, false);
        };
        let skip = |why: &str| {
            rebase_event(
                "order_rebase_skipped",
                format!(
                    "{{\"order_id\":\"{id}\",\"reason\":\"{why}\",\"q\":\"{}\",\"held\":\"{h}\"}}",
                    st.chain.q
                ),
            )
        };
        if h == 0 {
            // nothing measured: the Q balance couldn't be read (`delta` absent), or nothing arrived
            skip(if st.delta.is_none() { "q_unreadable" } else { "no_delta" });
            return (rid, false);
        }
        let leg2_dex = crate::chain::load_via(id).map(|v: OrderVia| v.leg2_dex).unwrap_or_else(|| {
            let fz = super::exec::Fz::of(self, st.venues.as_deref(), st.settle.fee_bps);
            let me = env::current_account_id();
            let e = fz.env(self, &me, env::block_timestamp());
            super::leg_info(&e, &st.chain.leg2, true)
                .map(|l| l.dex)
                .unwrap_or_else(|_| env::panic_str("E_STATE"))
        });
        // the pro-rata base: the whole measured delta (a 1.6.0-shaped receipt has none: `credited`, the
        // stricter base, which never lowers the user's bound)
        let delta = st.delta.or(st.credited).map_or(h, |d| d.0);
        let used1 = st.used1.map_or(st.settle.amount.0, |u| u.0);
        let in_place = used1 >= o.amount_in.0;
        let o_min = if in_place {
            o.min_out.0
        } else {
            mul_div_ceil(o.min_out.0, used1, o.amount_in.0.max(1)).max(1)
        };
        let min_out = rebased_min(o_min, h, delta, st.rate);
        let new = Order {
            token_in: st.chain.q.clone(),
            token_out: o.token_out.clone(),
            amount_in: U128(h),
            min_out: U128(min_out),
            trigger_meta: o.trigger_meta.clone(),
            expires_at_ns: o.expires_at_ns,
            dexes: vec![leg2_dex.clone()],
            pending: false,
        };
        let (nid, held_rid) = if in_place {
            (id, rid.clone())
        } else {
            match crate::new_order_slot(
                o.expires_at_ns.0,
                self.route_limit(crate::platform::model::L_MAX_OPEN_ORDERS),
            ) {
                Some(n) => (n, format!("order:{n}")),
                None => {
                    skip("orders_full");
                    let mut held_rid = format!("{rid}:h{}", env::block_height());
                    let mut n = 1u64;
                    while load_route(&held_rid).is_some() {
                        held_rid = format!("{rid}:h{}:{n}", env::block_height());
                        n += 1;
                    }
                    return (held_rid, false);
                }
            }
        };
        if in_place {
            crate::chain::remove_via(id);
            crate::venues::order_terms::remove(id);
            drop_side(id);
        }
        crate::save_order(nid, &new);
        // v1.7 (C70-40): the order's builder carries over (in place it stays under the same id), so the rebased
        // order's fire charges it by the rule ours follows there
        if let (false, Some(b)) = (in_place, crate::builder::load_order(id)) {
            crate::builder::save_order(nid, &b);
        }
        // C70-28: the same id under new terms is a new revision (a new id starts at 0)
        if in_place {
            crate::fires::revise(nid);
        }
        write(
            &key(K_REBASED, nid),
            &Rebased { reason: reason.to_string(), held_rid: held_rid.clone(), from: U64(id) },
        );
        rebase_event(
            "order_rebased",
            format!(
                "{{\"order_id\":\"{nid}\",\"from\":\"{id}\",\"token_in\":\"{}\",\"amount_in\":\"{h}\",\"token_out\":\"{}\",\"min_out\":\"{min_out}\",\"dex\":\"{leg2_dex}\",\"reason\":\"{reason}\",\"held_rid\":{}}}",
                st.chain.q,
                o.token_out,
                crate::jstr(&held_rid)
            ),
        );
        (held_rid, in_place)
    }
}

/// Post-rebase settlement storage cushion (`rv<id>` = 58 B + `uw` = 58 B + slack, UNR-E-16).
pub const SETTLE_TAIL_BYTES: u64 = 256;

impl TradingAccount {
    /// Minimum rational `ChainRate` across a non-empty slice of edges (None if any edge lacks a rate).
    fn min_edge_rate(edges: &[&RouteEdge]) -> Option<ChainRate> {
        let mut best: Option<ChainRate> = None;
        for e in edges {
            let r = e.rate?;
            best = Some(match best {
                None => r,
                Some(b) if route::wide_ge(b, r) => r,
                Some(b) => b,
            });
        }
        best
    }

    /// §4.4 (UNR-E-36, UNR-E-16, UNR-E-33): rebase every held middle of a route order fire,
    /// computing bounds strictly from stored terms and actual settled amounts (never fired `min0`
    /// weights), preserving every consumer edge's stored rate floor, verifying same-DEX disjointness
    /// on rebased route tails, and checking exact storage headroom against `free_liquid()` before
    /// allocating an order slot or mutating state.
    pub(crate) fn rebase_route(&mut self, st: &RouteSt) -> bool {
        let Some(id) = st.settle.order_id.map(|x| x.0) else {
            return false;
        };
        let Some(orig) = crate::load_order(id) else {
            return false;
        };
        let ro = crate::chain::load_order_route(id);
        let r = &st.route;
        let mids = route::mids_of(r);
        let legs = route::legs_of(r);
        let mut keep = false;
        let mut used_in_place = false;
        let builder = crate::builder::load_order(id);
        // Stored edges & mids (fallback to `r` if absent — defensive, order fires always store `ro`).
        let stored_v1 = ro.as_ref().map(|c| c.v1().clone());
        let stored_mids: Vec<(u128, u128)> = match &stored_v1 {
            Some(v) => v.mids.iter().flat_map(|l| l.iter().map(|m| (m.min_mid.0, m.max_mid.0))).collect(),
            None => mids.iter().map(|(_, m)| (m.min_mid.0, m.max_mid.0)).collect(),
        };
        let edges_view: Vec<RouteEdge> = match &ro {
            Some(c) => c.to_view(&orig.dexes).edges,
            None => legs
                .iter()
                .map(|(k, l)| RouteEdge {
                    layer: *k as u8,
                    from: l.from,
                    to: l.to,
                    venues: vec![orig.dexes[0].clone()],
                    rate: match &l.input {
                        route::LegIn::Share { rate, .. } => Some(*rate),
                        route::LegIn::Exact { amount, min_out } if amount.0 > 0 && min_out.0 > 0 => {
                            Some(ChainRate { out: *min_out, per: *amount })
                        }
                        _ => None,
                    },
                })
                .collect(),
        };
        // UNR-E-36: propagate actual layer-0 `used` input along the DAG (never fired `min0` weights).
        let mut mid_in = vec![0u128; mids.len()];
        for (g, (k, l)) in legs.iter().enumerate() {
            let u = st.used.get(g).map_or(0, |x| x.0);
            if u == 0 || l.to == 0 {
                continue;
            }
            let dst = usize::from(l.to) - 1;
            if *k == 0 {
                mid_in[dst] = mid_in[dst].saturating_add(u);
            } else {
                let src = usize::from(l.from) - 1;
                let denom = st.credited.get(src).map_or(0, |x| x.0).max(u).max(1);
                let share = mul_div_ceil(mid_in[src], u, denom);
                mid_in[dst] = mid_in[dst].saturating_add(share);
            }
        }
        let mut held_weight = vec![0u128; mids.len()];
        let mut total_held_weight = 0u128;
        for m in 0..mids.len() {
            let h = st.held.get(m).map_or(0, |x| x.0);
            if h > 0 {
                let dm = st.delta.get(m).map_or(h, |d| d.0).max(h).max(1);
                let w = mul_div_ceil(mid_in[m], h, dm).max(1);
                held_weight[m] = w;
                total_held_weight = total_held_weight.saturating_add(w);
            }
        }
        let rem_out = mul_div_ceil(orig.min_out.0, st.used1.0, orig.amount_in.0.max(1)).saturating_sub(st.out.0);
        let byte_cost = env::storage_byte_cost().as_yoctonear();
        let hold = crate::chain::escrow_total().saturating_add(crate::pending_key_hold());
        let bld_bytes_vec: Option<Vec<u8>> =
            builder.as_ref().map(|b| borsh::to_vec(b).unwrap_or_else(|_| crate::fail("E_STATE")));
        let bld_bytes: u64 = bld_bytes_vec.as_ref().map_or(0, |v| 40 + 10 + v.len() as u64);
        let rc_extra_const: u64 = if ro.is_some() { 8 } else { 54 };

        for m in 0..mids.len() {
            let h = st.held.get(m).map_or(0, |x| x.0);
            let reason_opt = st.held_reason.get(m).and_then(|x| x.as_deref());
            if h == 0 && reason_opt != Some("not_delivered") {
                continue;
            }
            let m_id = m as u8 + 1;
            let q = &mids[m].1.token;
            let cons_edges: Vec<&RouteEdge> = edges_view.iter().filter(|e| e.from == m_id).collect();
            let mut tail_mids: Vec<u8> = vec![];
            let mut tail_edges: Vec<&RouteEdge> = vec![];
            for k in 0..r.layers.len() {
                for e in edges_view.iter().filter(|e| usize::from(e.layer) == k) {
                    if e.from == m_id || tail_mids.contains(&e.from) {
                        tail_edges.push(e);
                        if e.to != 0 && !tail_mids.contains(&e.to) {
                            tail_mids.push(e.to);
                        }
                    }
                }
            }
            let is_plain = tail_mids.is_empty();
            let tail_str = if is_plain { "plain" } else { "route" };
            let mid_1based = m + 1;
            let skip = |why: &str| {
                rebase_event(
                    "order_rebase_skipped",
                    format!(
                        "{{\"order_id\":\"{id}\",\"reason\":\"{why}\",\"q\":\"{q}\",\"held\":\"{h}\",\"mid\":{mid_1based},\"tail\":\"{tail_str}\"}}"
                    ),
                )
            };
            if h == 0 {
                let unreadable = st.unreadable.get(m).copied().unwrap_or(false);
                skip(if unreadable { "q_unreadable" } else { "no_delta" });
                continue;
            }
            let reason = reason_opt.unwrap_or("leg_failed");
            // UNR-E-36: partition `rem_out` strictly across held middles by actual layer-0 used input.
            let share_out = if total_held_weight > 0 {
                mul_div_ceil(rem_out, held_weight[m], total_held_weight)
            } else {
                rem_out
            };
            // Compute minimum stored-rate path floor from `m_id` through `tail_edges` to every node.
            let mut node_min: Vec<Option<u128>> = vec![None; mids.len() + 1];
            node_min[usize::from(m_id)] = Some(h);
            for k in 0..r.layers.len() {
                let mut layer_updates: Vec<(usize, u128)> = vec![];
                for e in tail_edges.iter().filter(|e| usize::from(e.layer) == k) {
                    if let (Some(src_amt), Some(rt)) = (node_min[usize::from(e.from)], e.rate) {
                        let v = rt.min_for(src_amt);
                        layer_updates.push((usize::from(e.to), v));
                    }
                }
                for (dst, v) in layer_updates {
                    node_min[dst] = Some(match node_min[dst] {
                        None => v,
                        Some(prev) => prev.min(v),
                    });
                }
            }
            let single_rate = if is_plain { Self::min_edge_rate(&cons_edges) } else { None };
            let path_out_floor = if is_plain {
                single_rate.map_or(0, |rt| rt.min_for(h))
            } else {
                node_min[0].unwrap_or(0)
            };
            let min_out = share_out.max(path_out_floor).max(1);
            let mut dexes: Vec<AccountId> = vec![];
            for e in &tail_edges {
                for v in &e.venues {
                    if !dexes.contains(v) {
                        dexes.push(v.clone());
                    }
                }
            }
            if dexes.is_empty() {
                dexes = orig.dexes.clone();
            }
            let new_route_class = if is_plain {
                None
            } else {
                let mut old_layers: Vec<u8> = tail_edges.iter().map(|e| e.layer).collect();
                old_layers.sort_unstable();
                old_layers.dedup();
                let new_idx = |old_id: u8| -> u8 {
                    tail_mids.iter().position(|x| *x == old_id).map_or(0, |p| p as u8 + 1)
                };
                let new_edges: Vec<RouteEdge> = tail_edges
                    .iter()
                    .map(|e| {
                        let nl = old_layers.iter().position(|x| *x == e.layer).unwrap_or(0) as u8;
                        RouteEdge {
                            layer: nl,
                            from: if e.from == m_id { 0 } else { new_idx(e.from) },
                            to: if e.to == 0 { 0 } else { new_idx(e.to) },
                            venues: e.venues.clone(),
                            // UNR-E-01 & UNR-E-36: preserve stored rate floor on nl == 0 too!
                            rate: e.rate,
                        }
                    })
                    .collect();
                // UNR-E-36: a downstream middle receives 100% of rebased flow only when layers
                // 0..=nl have no branching (>1 distinct destination) and no `to == 0` bypass, and
                // no later layer skips past `nl` from an earlier node. Multi-branch tails relax
                // `min_mid` to 1 while per-leg stored `rate` floors + `new_ord.min_out` enforce
                // pricing on every split.
                let mut new_mid_layer: Vec<u8> = vec![0; tail_mids.len()];
                for (pos, &old_id) in tail_mids.iter().enumerate() {
                    let (old_layer, _) = mids[usize::from(old_id) - 1];
                    new_mid_layer[pos] =
                        old_layers.iter().position(|x| usize::from(*x) == old_layer).unwrap_or(0) as u8;
                }
                let is_mandatory_node = |nm: u8, nl: u8| -> bool {
                    for l in 0..=nl {
                        let mut dests: Vec<u8> = vec![];
                        for e in new_edges.iter().filter(|e| e.layer == l) {
                            if e.to == 0 {
                                return false;
                            }
                            if !dests.contains(&e.to) {
                                dests.push(e.to);
                            }
                        }
                        if dests.len() != 1 || (l == nl && dests[0] != nm) {
                            return false;
                        }
                    }
                    // No skip-layer edge from root (0) or an earlier layer (< nl) past layer `nl`.
                    !new_edges.iter().any(|e| {
                        e.layer > nl
                            && (e.from == 0
                                || new_mid_layer
                                    .get(usize::from(e.from) - 1)
                                    .is_some_and(|&fl| fl < nl))
                    })
                };
                let mut new_mids: Vec<Vec<RouteMid>> = vec![vec![]; old_layers.len()];
                for &old_id in &tail_mids {
                    let old_idx = usize::from(old_id) - 1;
                    let (old_layer, sm) = mids[old_idx];
                    let Some(nl) = old_layers.iter().position(|x| usize::from(*x) == old_layer) else {
                        continue;
                    };
                    let nm = new_idx(old_id);
                    let (smin, smax) = stored_mids[old_idx];
                    let rate_floor = node_min[usize::from(old_id)].unwrap_or(0);
                    let mandatory = is_mandatory_node(nm, nl as u8);
                    let n_min = if mandatory {
                        if rate_floor > 0 { rate_floor } else { smin }.max(1)
                    } else {
                        1
                    };
                    let n_max = smax.max(rate_floor).max(n_min);
                    new_mids[nl].push(RouteMid {
                        token: sm.token.clone(),
                        min_mid: U128(n_min),
                        max_mid: U128(n_max),
                    });
                }
                // UNR-E-33: reject unfireable same-DEX diamond tail subgraphs cleanly.
                let same_dex_bad = (1..=tail_mids.len() as u8).any(|nm| {
                    let prod: Vec<&AccountId> =
                        new_edges.iter().filter(|e| e.to == nm).flat_map(|e| e.venues.iter()).collect();
                    let cons: Vec<&AccountId> =
                        new_edges.iter().filter(|e| e.from == nm).flat_map(|e| e.venues.iter()).collect();
                    !prod.iter().any(|p| cons.iter().any(|c| *p != *c))
                });
                if same_dex_bad {
                    skip("same_dex");
                    continue;
                }
                Some(RouteClass::from_checked(&RouteClassIn { mids: new_mids, edges: new_edges }, &dexes))
            };
            // UNR-E-16: construct records and verify exact net storage bytes + SETTLE_TAIL_BYTES against
            // `free_liquid()` BEFORE allocating an order slot or mutating state.
            let can_in_place = st.used1.0 >= orig.amount_in.0 && st.out.0 == 0 && !used_in_place;
            let main_dex = dexes[0].clone();
            let new_ord = Order {
                token_in: q.clone(),
                token_out: orig.token_out.clone(),
                amount_in: U128(h),
                min_out: U128(min_out),
                trigger_meta: orig.trigger_meta.clone(),
                expires_at_ns: orig.expires_at_ns,
                dexes,
                pending: false,
            };
            let held_rid = format!("{}:{}", st.rid, mid_1based);
            let rebased_rec = Rebased { reason: reason.to_string(), held_rid: held_rid.clone(), from: U64(id) };
            let ord_bytes = borsh::to_vec(&new_ord).unwrap_or_else(|_| crate::fail("E_STATE"));
            let ord_val_bytes = ord_bytes.len() as u64;
            let rb_bytes_vec = borsh::to_vec(&rebased_rec).unwrap_or_else(|_| crate::fail("E_STATE"));
            let rb_bytes = 40 + 10 + rb_bytes_vec.len() as u64;
            let rc_or_rr_bytes = match &new_route_class {
                Some(rc) => {
                    let ro_b = 40 + 10 + borsh::to_vec(rc).map_or(0, |v| v.len() as u64);
                    ro_b + rc_extra_const
                }
                None if single_rate.is_some() => 82,
                None => 0,
            };
            let net_bytes: u64 = if can_in_place {
                let old_ord_val = borsh::to_vec(&orig).map_or(0, |v| v.len() as u64);
                let old_ro_bytes = ro
                    .as_ref()
                    .map_or(0, |c| 40 + 10 + borsh::to_vec(c).map_or(0, |v| v.len() as u64));
                let add = ord_val_bytes.saturating_sub(old_ord_val) + rb_bytes + rc_or_rr_bytes + 58;
                add.saturating_sub(old_ro_bytes)
            } else {
                16 + (40 + 9 + ord_val_bytes) + bld_bytes + rb_bytes + rc_or_rr_bytes
            };
            let need_near = u128::from(net_bytes.saturating_add(SETTLE_TAIL_BYTES)).saturating_mul(byte_cost);
            if crate::liquid_balance().saturating_sub(hold) < need_near {
                skip("storage");
                continue;
            }
            let (nid, in_place) = if can_in_place {
                used_in_place = true;
                (id, true)
            } else {
                match crate::new_order_slot(
                    orig.expires_at_ns.0,
                    self.route_limit(crate::platform::model::L_MAX_OPEN_ORDERS),
                ) {
                    Some(n) => (n, false),
                    None => {
                        skip("orders_full");
                        continue;
                    }
                }
            };
            if in_place {
                keep = true;
                crate::chain::remove_order_route(id);
                crate::venues::order_terms::remove(id);
                drop_rebased(id);
            } else if let Some(b) = &bld_bytes_vec {
                crate::builder::save_order_bytes(nid, b);
            }
            crate::save_order(nid, &new_ord);
            if let Some(rc) = new_route_class {
                crate::chain::save_order_route(nid, &rc);
            } else if let Some(rt) = single_rate {
                save_rate(nid, &rt);
            }
            if in_place {
                crate::fires::revise(nid);
            }
            env::storage_write(&key(K_REBASED, nid), &rb_bytes_vec);
            rebase_event(
                "order_rebased",
                format!(
                    "{{\"order_id\":\"{nid}\",\"from\":\"{id}\",\"token_in\":\"{q}\",\"amount_in\":\"{h}\",\"token_out\":\"{}\",\"min_out\":\"{min_out}\",\"dex\":\"{main_dex}\",\"reason\":\"{reason}\",\"held_rid\":{},\"mid\":{mid_1based},\"tail\":\"{tail_str}\"}}",
                    orig.token_out,
                    crate::jstr(&held_rid)
                ),
            );
        }
        keep
    }
}

/// O-04: the stored rate of a Chain order being placed must be a real ratio (E_BAD_ORDER otherwise).
pub fn check_rate(r: Option<&ChainRate>) -> Result<(), &'static str> {
    if r.is_some_and(|r| !r.valid()) {
        return Err("E_BAD_ORDER");
    }
    Ok(())
}

// Views (A-04 P4): `get_orders` shows `rb` and `rr`; these read one order's.
crate::near_json! {
    pub fn get_order_rebase(&self, order_id: U64) -> Option<Rebased> {
        load_rebased(order_id.0)
    }

    pub fn get_order_rate(&self, order_id: U64) -> Option<ChainRate> {
        load_rate(order_id.0)
    }
}
