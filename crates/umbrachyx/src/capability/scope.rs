//! What a token allows, put into words for whoever holds it, so an agent
//! can ask before it tries.
//!
//! Nothing here decides a request: [`Verified::authorize`] does, by
//! biscuit. This reads the same token through biscuit's own types: the
//! facts the issuer signed, and the checks of every block, which are the
//! ones [`issue`](super::issue) and [`narrow`](super::narrow) write. A
//! holder can append any check biscuit allows; one not of those shapes is
//! counted, not guessed at, so the answer never claims to be all that
//! limits the token. All of it is in the token already, which its holder
//! can read without asking.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use biscuit_auth::AuthorizerBuilder;
use biscuit_auth::builder::{Binary, Check, CheckKind, Op, Rule, Term};

use super::{Denied, LIMITS, MAIN_BRANCH, Operation, Verified, undecided};

/// What the issuer granted less what every holder took away since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// In the order read, write, approve.
    pub operations: Vec<Operation>,
    /// Every key allowed starts with this. `None` when no key is allowed:
    /// a holder narrowed the token to keys outside what it had.
    pub key_prefix: Option<String>,
    /// Sorted.
    pub columns: Vec<String>,
    /// The earliest of the token's expiries. `None` for a token that has
    /// none, which [`issue`](super::issue) never makes.
    pub expires: Option<SystemTime>,
    /// Checks in the token that are none of the above. Each can only
    /// refuse more.
    pub other_checks: usize,
}

/// One check of a token, as far as it can be put into words.
pub(super) enum Limit {
    Expires(u64),
    Operation(String),
    KeyPrefix(String),
    Column(String),
    /// The issuer's check that writes do not go to `main`.
    NotMain,
    Other,
}

impl Verified {
    /// What the token allows now, narrowings included.
    pub fn scope(&self) -> Result<Scope, Denied> {
        let holder = self.holder()?;
        let mut authorizer = AuthorizerBuilder::new()
            .set_limits(LIMITS)
            .build(&self.0)
            .map_err(|_| Denied::Invalid)?;
        // A query sees the first block's facts only, as the policy does.
        let granted: Vec<(String,)> = authorizer
            .query("operation($o) <- operation_allowed($o)")
            .map_err(|error| undecided(&error))?;
        let mut scope = Scope {
            operations: [Operation::Read, Operation::Write, Operation::Approve]
                .into_iter()
                .filter(|operation| granted.iter().any(|(name,)| name == operation.name()))
                .collect(),
            key_prefix: Some(holder.key_prefix),
            columns: holder.columns,
            expires: None,
            other_checks: 0,
        };
        // The checks of every block, the issuer's and each holder's.
        let (_, _, checks, _) = authorizer.dump();
        for check in &checks {
            scope.apply(limit(check));
        }
        Ok(scope)
    }
}

impl Scope {
    /// Whether `key` lies where this token's keys do: under its prefix,
    /// in one of its columns, text, and the token reads at all. Cheap, for
    /// passing over the keys of a listing that are not the token's. It
    /// decides nothing: a key it admits is shown only if
    /// [`Verified::authorize`] allows it, and one it does not admit that
    /// call would refuse too, since every limit here is one the token
    /// carries.
    pub fn admits(&self, key: &[u8]) -> bool {
        let (Some(prefix), Ok(key)) = (&self.key_prefix, std::str::from_utf8(key)) else {
            return false;
        };
        let column = key.rsplit('/').next().unwrap_or(key);
        self.operations.contains(&Operation::Read)
            && key.starts_with(prefix.as_str())
            && self.columns.iter().any(|allowed| allowed == column)
    }

    fn apply(&mut self, limit: Limit) {
        match limit {
            Limit::Expires(seconds) => {
                let expires = UNIX_EPOCH + Duration::from_secs(seconds);
                self.expires = Some(self.expires.map_or(expires, |held| held.min(expires)));
            }
            Limit::Operation(name) => self.operations.retain(|operation| operation.name() == name),
            Limit::KeyPrefix(prefix) => {
                self.key_prefix = self
                    .key_prefix
                    .take()
                    .and_then(|held| longer_prefix(held, prefix));
            }
            Limit::Column(name) => self.columns.retain(|column| *column == name),
            Limit::NotMain => {}
            Limit::Other => self.other_checks += 1,
        }
    }
}

/// The prefix of the keys that start with both `a` and `b`: the longer,
/// when it starts with the other. `None` when no key starts with both.
fn longer_prefix(a: String, b: String) -> Option<String> {
    if a.starts_with(&b) {
        Some(a)
    } else if b.starts_with(&a) {
        Some(b)
    } else {
        None
    }
}

pub(super) fn limit(check: &Check) -> Limit {
    if check.kind != CheckKind::One {
        return Limit::Other;
    }
    if is_not_main(check) {
        return Limit::NotMain;
    }
    let [rule] = check.queries.as_slice() else {
        return Limit::Other;
    };
    if let Some(name) = stated(rule, "operation") {
        return Limit::Operation(name.to_owned());
    }
    if let Some(name) = stated(rule, "column") {
        return Limit::Column(name.to_owned());
    }
    match compared(rule, "key") {
        Some((Binary::Prefix, Term::Str(prefix))) => return Limit::KeyPrefix(prefix.clone()),
        Some(_) => return Limit::Other,
        None => {}
    }
    match compared(rule, "time") {
        Some((Binary::LessOrEqual, Term::Date(seconds))) => Limit::Expires(*seconds),
        _ => Limit::Other,
    }
}

/// The text in `check if <fact>("text")`, a rule that asks only that the
/// request states that fact.
fn stated<'a>(rule: &'a Rule, fact: &str) -> Option<&'a str> {
    let [predicate] = rule.body.as_slice() else {
        return None;
    };
    match predicate.terms.as_slice() {
        [Term::Str(text)]
            if predicate.name == fact && rule.expressions.is_empty() && rule.scopes.is_empty() =>
        {
            Some(text)
        }
        _ => None,
    }
}

/// The comparison and the value in `check if <fact>($x), $x <op> value`:
/// a rule that compares what the request states for that fact with one
/// value, and asks nothing else.
fn compared<'a>(rule: &'a Rule, fact: &str) -> Option<(&'a Binary, &'a Term)> {
    let ([predicate], [expression]) = (rule.body.as_slice(), rule.expressions.as_slice()) else {
        return None;
    };
    let [Term::Variable(variable)] = predicate.terms.as_slice() else {
        return None;
    };
    if predicate.name != fact || !rule.scopes.is_empty() {
        return None;
    }
    match expression.ops.as_slice() {
        [
            Op::Value(Term::Variable(left)),
            Op::Value(value),
            Op::Binary(binary),
        ] if left == variable => Some((binary, value)),
        _ => None,
    }
}

/// Whether `check` is the one [`issue`](super::issue) writes so that a
/// write to `main` is refused as that: a read, an approval, or a branch
/// other than `main`.
fn is_not_main(check: &Check) -> bool {
    let [read, approve, branch] = check.queries.as_slice() else {
        return false;
    };
    stated(read, "operation") == Some(Operation::Read.name())
        && stated(approve, "operation") == Some(Operation::Approve.name())
        && matches!(
            compared(branch, "branch"),
            Some((Binary::NotEqual | Binary::HeterogeneousNotEqual, Term::Str(main)))
                if main == MAIN_BRANCH
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::{Grant, Narrowing, issue, narrow};
    use biscuit_auth::KeyPair;

    const HOUR: Duration = Duration::from_secs(3_600);

    fn grant(operations: &'static [Operation], expires: SystemTime) -> Grant<'static> {
        Grant {
            operations,
            key_prefix: "player/42/",
            columns: &["item", "gems"],
            purpose: "answer ticket 8812",
            expires,
            subject: "agent:support",
            branch: "agent/support",
        }
    }

    fn whole_seconds(time: SystemTime) -> SystemTime {
        let seconds = time
            .duration_since(UNIX_EPOCH)
            .expect("after 1970")
            .as_secs();
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn a_scope_admits_the_keys_under_its_prefix_in_its_columns() {
        let root = KeyPair::new();
        let token =
            issue(&root, &grant(&[Operation::Read], SystemTime::now() + HOUR)).expect("issues");
        let verified = |token: &[u8]| Verified::new(token, root.public()).expect("verifies");
        let narrowed = |narrowing: &Narrowing<'_>| {
            let token = narrow(&token, root.public(), narrowing).expect("narrows");
            verified(&token).scope().expect("reads")
        };

        let scope = verified(&token).scope().expect("reads");
        let one_column = narrowed(&Narrowing {
            column: Some("gems"),
            ..Narrowing::default()
        });
        let writes_only = narrowed(&Narrowing {
            operation: Some(Operation::Write),
            ..Narrowing::default()
        });
        let nowhere = narrowed(&Narrowing {
            key_prefix: Some("player/7/"),
            ..Narrowing::default()
        });

        assert!(scope.admits(b"player/42/gems"));
        assert!(scope.admits(b"player/42/bag/item"));
        assert!(!scope.admits(b"player/42/email"));
        assert!(!scope.admits(b"player/420/gems"));
        assert!(!scope.admits(b"player/42"));
        assert!(!scope.admits(&[b'p', 0xff, b'/', b'g']));
        assert!(one_column.admits(b"player/42/gems"));
        assert!(!one_column.admits(b"player/42/item"));
        assert!(!writes_only.admits(b"player/42/gems"));
        assert!(!nowhere.admits(b"player/42/gems"));
        assert!(!nowhere.admits(b"player/7/gems"));
    }

    #[test]
    fn an_issued_token_allows_what_was_granted() {
        let root = KeyPair::new();
        let expires = SystemTime::now() + HOUR;
        let token =
            issue(&root, &grant(&[Operation::Write, Operation::Read], expires)).expect("issues");

        let scope = Verified::new(&token, root.public())
            .expect("verifies")
            .scope()
            .expect("reads");

        assert_eq!(
            scope,
            Scope {
                operations: vec![Operation::Read, Operation::Write],
                key_prefix: Some("player/42/".to_owned()),
                columns: vec!["gems".to_owned(), "item".to_owned()],
                expires: Some(whole_seconds(expires)),
                other_checks: 0,
            }
        );
    }

    #[test]
    fn each_narrowing_takes_away_and_none_gives_back() {
        let root = KeyPair::new();
        let expires = SystemTime::now() + HOUR;
        let token =
            issue(&root, &grant(&[Operation::Read, Operation::Write], expires)).expect("issues");
        let narrowed = narrow(
            &token,
            root.public(),
            &Narrowing {
                operation: Some(Operation::Read),
                key_prefix: Some("player/42/it"),
                column: Some("item"),
                expires: Some(expires - HOUR / 2),
            },
        )
        .expect("narrows");
        // A later holder asks for more than it was handed.
        let widened = narrow(
            &narrowed,
            root.public(),
            &Narrowing {
                operation: None,
                key_prefix: Some("player/"),
                column: None,
                expires: Some(expires + HOUR),
            },
        )
        .expect("appends");

        let scope = Verified::new(&widened, root.public())
            .expect("verifies")
            .scope()
            .expect("reads");

        assert_eq!(
            scope,
            Scope {
                operations: vec![Operation::Read],
                key_prefix: Some("player/42/it".to_owned()),
                columns: vec!["item".to_owned()],
                expires: Some(whole_seconds(expires - HOUR / 2)),
                other_checks: 0,
            }
        );
    }

    #[test]
    fn narrowings_that_cannot_both_hold_leave_nothing() {
        let root = KeyPair::new();
        let token = issue(
            &root,
            &grant(
                &[Operation::Read, Operation::Write],
                SystemTime::now() + HOUR,
            ),
        )
        .expect("issues");
        let narrowing = |operation, key_prefix, column| Narrowing {
            operation: Some(operation),
            key_prefix: Some(key_prefix),
            column: Some(column),
            expires: None,
        };
        let once = narrow(
            &token,
            root.public(),
            &narrowing(Operation::Read, "player/42/a", "gems"),
        )
        .expect("narrows");
        let twice = narrow(
            &once,
            root.public(),
            &narrowing(Operation::Write, "player/42/b", "item"),
        )
        .expect("narrows");

        let scope = Verified::new(&twice, root.public())
            .expect("verifies")
            .scope()
            .expect("reads");

        assert_eq!(scope.operations, []);
        assert_eq!(scope.key_prefix, None);
        assert!(scope.columns.is_empty());
    }

    #[test]
    fn a_token_that_approves_says_so() {
        let root = KeyPair::new();
        let token = issue(
            &root,
            &grant(
                &[Operation::Read, Operation::Approve],
                SystemTime::now() + HOUR,
            ),
        )
        .expect("issues");

        let scope = Verified::new(&token, root.public())
            .expect("verifies")
            .scope()
            .expect("reads");

        assert_eq!(scope.operations, [Operation::Read, Operation::Approve]);
    }
}
