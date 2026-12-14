//! A read decided without biscuit, for a token whose every fact and check
//! is one [`issue`](super::issue) and [`narrow`](super::narrow) write.
//!
//! Biscuit builds its facts and rules again for each request, about 18 µs,
//! which a connection that reads a key at a time pays for every key. What
//! such a token allows to be read is a few comparisons: its purpose, the
//! prefixes its keys start with, its columns, and when it expires. They
//! are read out of the token once ([`ReadScope::of`]) and each read is
//! decided from them ([`ReadScope::decide`]).
//!
//! The answer must be biscuit's, refusals and their reasons included, so
//! a token is read this way only when nothing in it could make biscuit
//! answer otherwise. Any of these leaves it to biscuit, for every request:
//!
//! - a check of a shape `issue` and `narrow` do not write, such as one on
//!   the branch, with several conditions, or `check all`;
//! - a rule in any block, or a fact in a block its holder appended: a
//!   block's checks see its own facts, so a check that looks like a
//!   narrowing may hold for another reason;
//! - a fact in the first block that `issue` does not write;
//! - a narrowing whose text holds `time(` or `branch(`: a refusal's
//!   reason is told from the text of the check that failed;
//! - more facts than [`MAX_FACTS`], where biscuit's own limit on facts
//!   could come into it.
//!
//! Only reads are decided here. A write or an approval goes to biscuit.

use std::time::UNIX_EPOCH;

use biscuit_auth::AuthorizerBuilder;

use super::scope::{Limit, limit};
use super::{BRANCH_FACT, Denied, LIMITS, Operation, Request, TIME_FACT, Verified};

/// The most facts a token may carry and still be read this way. Biscuit
/// refuses a request past 1,000 facts; this is far enough under it that
/// how biscuit counts them does not matter.
const MAX_FACTS: usize = 256;

/// The facts `issue` writes one of each of: who, where its writes go,
/// why, and the prefix of its keys.
const FACTS_OF_A_HOLDER: usize = 4;

/// What a token allows to be read, in full.
#[derive(Debug)]
pub(super) struct ReadScope {
    /// Whether the token reads at all: the issuer granted it and no
    /// holder narrowed the token to another operation.
    reads: bool,
    purpose: String,
    /// A key must start with every one: the issuer's and each holder's.
    prefixes: Vec<String>,
    /// The issuer's columns that every holder's narrowing left.
    columns: Vec<String>,
    /// The earliest expiry, in seconds since 1970 as biscuit holds a
    /// time. `None` for a token with none.
    expires: Option<u64>,
}

impl ReadScope {
    /// Reads `token`'s scope out of it, or `None` when what it holds is
    /// not exactly what this can decide (see the module).
    pub(super) fn of(token: &Verified) -> Option<Self> {
        let holder = token.holder().ok()?;
        let mut authorizer = AuthorizerBuilder::new()
            .set_limits(LIMITS)
            .build(&token.0)
            .ok()?;
        // Every block's facts, rules and checks, before anything is
        // evaluated.
        let (facts, rules, checks, _) = authorizer.dump();
        // A query sees the first block's facts only, as the policy does.
        let granted: Vec<(String,)> = authorizer
            .query("operation($o) <- operation_allowed($o)")
            .ok()?;
        // The facts found by name in the first block are all the facts
        // there are: none of another name, none in a later block.
        let known = FACTS_OF_A_HOLDER + granted.len() + holder.columns.len();
        if !rules.is_empty() || facts.len() != known || facts.len() > MAX_FACTS {
            return None;
        }
        let read = Operation::Read.name();
        let mut scope = Self {
            reads: granted.iter().any(|(name,)| name == read),
            purpose: holder.purpose,
            prefixes: vec![holder.key_prefix],
            columns: holder.columns,
            expires: None,
        };
        for check in &checks {
            match limit(check) {
                Limit::Expires(seconds) => {
                    scope.expires = Some(scope.expires.map_or(seconds, |held| held.min(seconds)));
                }
                Limit::Operation(name) if names_no_fact(&name) => scope.reads &= name == read,
                Limit::KeyPrefix(prefix) if names_no_fact(&prefix) => scope.prefixes.push(prefix),
                Limit::Column(name) if names_no_fact(&name) => {
                    scope.columns.retain(|column| *column == name);
                }
                // A read passes it whatever the branch.
                Limit::NotMain => {}
                Limit::Operation(_) | Limit::KeyPrefix(_) | Limit::Column(_) | Limit::Other => {
                    return None;
                }
            }
        }
        Some(scope)
    }

    /// Decides one read as biscuit would. An expired token is refused as
    /// expired whatever else the request is, as there.
    pub(super) fn decide(&self, request: &Request<'_>) -> Result<(), Denied> {
        debug_assert_eq!(request.operation, Operation::Read);
        let now = request
            .now
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        if self.expires.is_some_and(|expires| now > expires) {
            return Err(Denied::Expired);
        }
        let allowed = self.reads
            && request.purpose == self.purpose
            && self
                .prefixes
                .iter()
                .all(|prefix| request.key.starts_with(prefix.as_str()))
            && self.columns.iter().any(|column| column == request.column);
        if allowed {
            Ok(())
        } else {
            Err(Denied::OutOfScope)
        }
    }
}

/// Whether the text of a narrowing would not be taken for a check on the
/// time or the branch when the check fails.
fn names_no_fact(text: &str) -> bool {
    !text.contains(TIME_FACT) && !text.contains(BRANCH_FACT)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, SystemTime};

    use biscuit_auth::{Biscuit, BlockBuilder, KeyPair};

    use super::*;
    use crate::capability::{Grant, Narrowing, issue, narrow};

    const PURPOSE: &str = "answer ticket 8812";
    const BRANCH: &str = "agent/support";
    /// The second every token here expires at, unless it says otherwise.
    const EXPIRES: u64 = 1_800_000_000;

    fn at(seconds: u64, millis: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_millis(millis)
    }

    fn grant<'a>(
        operations: &'a [Operation],
        prefix: &'a str,
        columns: &'a [&'a str],
    ) -> Grant<'a> {
        Grant {
            operations,
            key_prefix: prefix,
            columns,
            purpose: PURPOSE,
            expires: at(EXPIRES, 0),
            subject: "agent:support",
            branch: BRANCH,
        }
    }

    fn issued(root: &KeyPair, operations: &[Operation]) -> Vec<u8> {
        issue(root, &grant(operations, "player/42/", &["gems", "item"])).expect("issues")
    }

    fn narrowed(root: &KeyPair, token: &[u8], narrowing: &Narrowing<'_>) -> Vec<u8> {
        narrow(token, root.public(), narrowing).expect("narrows")
    }

    /// `token` with a block of `code` appended, as any holder of a
    /// biscuit can with biscuit's own tools.
    fn appended(root: &KeyPair, token: &[u8], code: &str) -> Vec<u8> {
        let block = BlockBuilder::new()
            .code_with_params(code, HashMap::new(), HashMap::new())
            .expect("parses");
        Biscuit::from(token, root.public())
            .and_then(|token| token.append(block))
            .and_then(|token| token.to_vec())
            .expect("appends")
    }

    /// Tokens as `issue` and `narrow` make them.
    fn ordinary(root: &KeyPair) -> Vec<(&'static str, Vec<u8>)> {
        let read_write = issued(root, &[Operation::Read, Operation::Write]);
        let narrow = |narrowing: &Narrowing<'_>| narrowed(root, &read_write, narrowing);
        let key_prefix = |prefix| Narrowing {
            key_prefix: Some(prefix),
            ..Narrowing::default()
        };
        let many: Vec<String> = (0..250).map(|n| format!("c{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        vec![
            ("as issued", read_write.clone()),
            ("read only", issued(root, &[Operation::Read])),
            ("write only", issued(root, &[Operation::Write])),
            (
                "reads and approves",
                issued(root, &[Operation::Read, Operation::Approve]),
            ),
            (
                "narrowed to a prefix",
                narrow(&key_prefix("player/42/bag/")),
            ),
            (
                "narrowed to a prefix outside its own",
                narrow(&key_prefix("player/7/")),
            ),
            (
                "narrowed to a prefix twice",
                narrowed(
                    root,
                    &narrow(&key_prefix("player/42/b")),
                    &key_prefix("player/42/bag/"),
                ),
            ),
            (
                "narrowed to a column",
                narrow(&Narrowing {
                    column: Some("gems"),
                    ..Narrowing::default()
                }),
            ),
            (
                "narrowed to a column it does not have",
                narrow(&Narrowing {
                    column: Some("email"),
                    ..Narrowing::default()
                }),
            ),
            (
                "narrowed to reading",
                narrow(&Narrowing {
                    operation: Some(Operation::Read),
                    ..Narrowing::default()
                }),
            ),
            (
                "narrowed to writing",
                narrow(&Narrowing {
                    operation: Some(Operation::Write),
                    ..Narrowing::default()
                }),
            ),
            (
                "narrowed to expire sooner",
                narrow(&Narrowing {
                    expires: Some(at(EXPIRES - 100, 0)),
                    ..Narrowing::default()
                }),
            ),
            (
                "narrowed to expire later, which changes nothing",
                narrow(&Narrowing {
                    expires: Some(at(EXPIRES + 100, 0)),
                    ..Narrowing::default()
                }),
            ),
            (
                "narrowed every way at once",
                narrow(&Narrowing {
                    operation: Some(Operation::Read),
                    key_prefix: Some("player/42/bag/"),
                    column: Some("item"),
                    expires: Some(at(EXPIRES - 100, 0)),
                }),
            ),
            (
                "every key and no column",
                issue(root, &grant(&[Operation::Read], "", &[])).expect("issues"),
            ),
            (
                "every key",
                issue(root, &grant(&[Operation::Read], "", &["gems", ""])).expect("issues"),
            ),
            (
                "many columns",
                issue(root, &grant(&[Operation::Read], "player/", &many)).expect("issues"),
            ),
        ]
    }

    /// Tokens that hold something `issue` and `narrow` do not write.
    fn hand_written(root: &KeyPair) -> Vec<(&'static str, Vec<u8>)> {
        let read_write = issued(root, &[Operation::Read, Operation::Write]);
        let with = |code| appended(root, &read_write, code);
        let key_prefix = |prefix| Narrowing {
            key_prefix: Some(prefix),
            ..Narrowing::default()
        };
        let too_many: Vec<String> = (0..300).map(|n| format!("c{n}")).collect();
        let too_many: Vec<&str> = too_many.iter().map(String::as_str).collect();
        vec![
            (
                "kept to one branch",
                with(r#"check if branch("agent/support");"#),
            ),
            (
                "kept off main",
                with(r#"check if branch($b), $b != "main";"#),
            ),
            (
                "a check with two conditions",
                with(
                    r#"check if key($k), column($c), $k.starts_with("player/42/"), $c == "gems";"#,
                ),
            ),
            (
                "a check on every fact",
                with(r#"check all key($k), $k.starts_with("player/42/");"#),
            ),
            (
                "a check and the fact that passes it",
                with(r#"key("player/42/bag/item"); check if key("player/42/bag/item");"#),
            ),
            (
                "an operation check and the fact that passes it",
                with(r#"operation("write"); check if operation("write");"#),
            ),
            (
                "a fact that claims more",
                appended(
                    root,
                    &issued(root, &[Operation::Write]),
                    r#"operation_allowed("read");"#,
                ),
            ),
            ("a rule", with(r#"seen($k) <- key($k); check if seen($k);"#)),
            (
                "a prefix that reads as a check on the time",
                narrowed(root, &read_write, &key_prefix("player/42/time(")),
            ),
            (
                "a prefix that reads as a check on the branch",
                narrowed(root, &read_write, &key_prefix("player/42/branch(")),
            ),
            (
                "more columns than are read out",
                issue(root, &grant(&[Operation::Read], "player/", &too_many)).expect("issues"),
            ),
        ]
    }

    /// Reads of keys inside and outside the tokens, on several branches,
    /// for the token's purpose and another, before, at and after the
    /// second the tokens expire.
    fn reads(mut each: impl FnMut(&Request<'_>)) {
        let keys = [
            "player/42/gems",
            "player/42/item",
            "player/42/email",
            "player/42/bag/item",
            "player/42/bag/gems",
            "player/42/b",
            "player/42/",
            "player/42",
            "player/420/gems",
            "player/7/gems",
            "player/9/c7",
            "player/42/time(/gems",
            "player/42/branch(/item",
            "gems",
            "",
        ];
        let times = [
            at(EXPIRES - 100, 0),
            at(EXPIRES - 100, 999),
            at(EXPIRES - 99, 0),
            at(EXPIRES, 0),
            at(EXPIRES, 999),
            at(EXPIRES + 1, 0),
            at(0, 0),
        ];
        for key in keys {
            let last = key.rsplit('/').next().unwrap_or(key);
            for column in [last, "gems"] {
                for branch in ["main", BRANCH, "agent/events"] {
                    for purpose in [PURPOSE, "another purpose"] {
                        for now in times {
                            each(&Request {
                                operation: Operation::Read,
                                branch,
                                key,
                                column,
                                purpose,
                                now,
                            });
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_read_decided_from_the_scope_is_decided_as_biscuit_decides_it() {
        let root = KeyPair::new();
        let mut allowed = 0;
        let mut refused = std::collections::HashSet::new();
        for (name, token) in ordinary(&root) {
            let token = Verified::new(&token, root.public()).expect("verifies");
            let scope = ReadScope::of(&token).unwrap_or_else(|| panic!("{name}: not read out"));

            reads(|request| {
                let by_scope = scope.decide(request);
                let by_biscuit = token.authorize_within(request, LIMITS);

                assert_eq!(by_scope, by_biscuit, "{name}: {request:?}");
                // What every caller gets is the same answer.
                assert_eq!(token.authorize(request), by_biscuit, "{name}: {request:?}");
                match by_biscuit {
                    Ok(()) => allowed += 1,
                    Err(denied) => {
                        refused.insert(format!("{denied:?}"));
                    }
                }
            });
        }
        // The cases reach every answer a read of such a token can get.
        assert!(allowed > 100, "{allowed}");
        let mut refused: Vec<String> = refused.into_iter().collect();
        refused.sort();
        assert_eq!(refused, ["Expired", "OutOfScope"]);
    }

    #[test]
    fn a_token_holding_what_issue_and_narrow_do_not_write_is_left_to_biscuit() {
        let root = KeyPair::new();
        for (name, token) in hand_written(&root) {
            let token = Verified::new(&token, root.public()).expect("verifies");

            assert!(ReadScope::of(&token).is_none(), "{name}");
        }
    }

    /// Why each of those tokens has to be left to biscuit: read as the
    /// narrowing its check looks like, some would be answered otherwise.
    #[test]
    fn biscuit_answers_some_hand_written_tokens_as_no_narrowing_would_be() {
        let root = KeyPair::new();
        let tokens = hand_written(&root);
        let token = |wanted: &str| {
            let (_, token) = tokens
                .iter()
                .find(|(name, _)| *name == wanted)
                .expect("is among them");
            Verified::new(token, root.public()).expect("verifies")
        };
        let read = |key: &'static str, branch: &'static str| Request {
            operation: Operation::Read,
            branch,
            key,
            column: key.rsplit('/').next().unwrap_or(key),
            purpose: PURPOSE,
            now: at(EXPIRES - 200, 0),
        };

        // Its own fact passes its check, so it reads keys the check names
        // no prefix of.
        assert_eq!(
            token("a check and the fact that passes it").authorize(&read("player/42/gems", BRANCH)),
            Ok(())
        );
        assert_eq!(
            token("an operation check and the fact that passes it")
                .authorize(&read("player/42/gems", BRANCH)),
            Ok(())
        );
        // A fact its holder appended grants nothing.
        assert_eq!(
            token("a fact that claims more").authorize(&read("player/42/gems", BRANCH)),
            Err(Denied::OutOfScope)
        );
        // A read is refused for the branch, which no narrowing does.
        assert_eq!(
            token("kept to one branch").authorize(&read("player/42/gems", "main")),
            Err(Denied::OffBranch)
        );
        // A refused key under such a prefix is told as the check's text
        // reads, not as out of scope.
        assert_eq!(
            token("a prefix that reads as a check on the time")
                .authorize(&read("player/42/gems", BRANCH)),
            Err(Denied::Expired)
        );
    }
}
