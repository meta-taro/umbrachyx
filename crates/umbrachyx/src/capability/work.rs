//! What evaluating a token can cost, counted from what the token carries
//! before any of it is evaluated.
//!
//! A holder can append a block with biscuit's own tools, and a block can
//! hold facts, rules and checks. A check or a rule that names several
//! facts is tried against every combination of them: thirty facts taken
//! five at a time is 24 million combinations, and a token of 1.2 kB that
//! asked for that held a thread for 13.8 seconds. Biscuit's limits do not
//! stop it. They are looked at between rounds of rules and between checks,
//! not inside one, so they turn away a token only after its work is done.
//!
//! So the bound is on the token's shape, taken once, when the token is
//! read. It counts work, not time, and is the same on every machine.

use std::collections::HashMap;

use biscuit_auth::builder::{Check, Fact, Rule};
use biscuit_auth::{AuthorizerBuilder, Biscuit};

use super::{Denied, LIMITS, STATED_FACTS};

/// The most work one request may ask for: each fact the token carries is
/// one, and each combination of facts a rule or a check may be tried
/// against is one.
///
/// A token as [`issue`](super::issue) and [`narrow`](super::narrow) make
/// it costs under 20 plus one for each column, so this leaves ordinary
/// tokens a wide margin. On a laptop, tokens made to sit just under the
/// bound took 1.2 to 1.3 ms to check where an ordinary one takes about
/// 20 µs.
const MAX_WORK: u64 = 10_000;

/// How many facts there may be of each name.
type Counts<'a> = HashMap<&'a str, u64>;

/// Refuses a token whose evaluation could cost more than [`MAX_WORK`].
pub(super) fn bounded(token: &Biscuit) -> Result<(), Denied> {
    let authorizer = AuthorizerBuilder::new()
        .set_limits(LIMITS)
        .build(token)
        .map_err(|_| Denied::Invalid)?;
    // Every block's facts, rules and checks. Nothing has been evaluated.
    let (facts, rules, checks, _) = authorizer.dump();
    if work(&facts, &rules, &checks) > MAX_WORK {
        return Err(Denied::TooCostly);
    }
    Ok(())
}

/// At least what one request costs. Facts are counted by name only, as if
/// every fact of a name matched wherever that name is written and every
/// block saw every other's, so the count is never under the real one.
fn work(facts: &[Fact], rules: &[Rule], checks: &[Check]) -> u64 {
    let mut carried: Counts = STATED_FACTS.iter().map(|name| (*name, 1)).collect();
    for fact in facts {
        *carried.entry(fact.predicate.name.as_str()).or_default() += 1;
    }
    let mut work = facts.len() as u64;
    // Biscuit applies every rule to what the round before left, until a
    // round adds nothing. Each round here holds at least the facts that
    // round could, so it costs at least as much. Rules that feed
    // themselves grow until they pass the bound.
    let mut held = carried.clone();
    for _ in 0..LIMITS.max_iterations {
        let mut next = carried.clone();
        for rule in rules {
            let derived = combinations(rule, &held);
            work = work.saturating_add(derived.max(1));
            let count = next.entry(rule.head.name.as_str()).or_default();
            *count = count.saturating_add(derived);
        }
        if work > MAX_WORK || next == held {
            break;
        }
        held = next;
    }
    checks
        .iter()
        .flat_map(|check| &check.queries)
        .fold(work, |work, query| {
            work.saturating_add(combinations(query, &held).max(1))
        })
}

/// How many ways the facts counted in `held` fill the body of `rule`.
fn combinations(rule: &Rule, held: &Counts) -> u64 {
    rule.body
        .iter()
        .map(|predicate| held.get(predicate.name.as_str()).copied().unwrap_or(0))
        .fold(1, u64::saturating_mul)
}
