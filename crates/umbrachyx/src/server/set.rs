//! `SET` with a precondition, as Valkey takes it: `SET key value NX`,
//! `SET key value XX` and `SET key value IFEQ comparison-value`.
//!
//! With `NX` the key is set only if it holds nothing, with `XX` only if
//! it holds a value, and with `IFEQ` only if it holds the comparison
//! value, which a key that holds nothing does not. One `SET` takes one
//! of the three. The reply is `OK`, or nil if the key was not set.
//!
//! With `GET` the reply is what the key held before instead, set or
//! not, or nil if it held nothing. After `NX`, nil says the key was
//! set, and a value is what was in the way. After `IFEQ`, the key was
//! set if the reply is the comparison value, and what comes back
//! otherwise is the value to try again from. `GET` with `XX` is not
//! taken: a write that was made is answered without what it replaced,
//! and here that is a value the client did not name.
//!
//! The serving thread does not compare: a write another connection
//! queued could land between its look and its write. The comparison
//! goes with the write to the thread that applies writes, and is made
//! there, in order with every other write (see `Writer::send_if`).

use super::resp::Reply;
use super::session::Session;
use super::{Server, Step, set_reply};
use crate::log::Edit;
use crate::store::{Expected, Holds, Pending, PendingPut, StoreError};

/// What the options of a `SET` ask for.
pub(super) struct Condition {
    /// What the key must hold: nothing for `NX`, anything for `XX`, the
    /// comparison value for `IFEQ`.
    holds: Holds,
    /// Whether `GET` was given.
    returns_previous: bool,
}

impl Condition {
    /// The options after the key and the value of a `SET`: `None` if
    /// there are none, and an error for any this server does not take.
    pub(super) fn parse(options: &[Vec<u8>]) -> Result<Option<Self>, Reply> {
        let mut holds = None;
        let mut returns_previous = false;
        let mut options = options.iter();
        while let Some(option) = options.next() {
            // A second condition is a syntax error, as in Valkey: the
            // three exclude each other.
            let is_repeated = if option.eq_ignore_ascii_case(b"NX") {
                holds.replace(Holds::Nothing).is_some()
            } else if option.eq_ignore_ascii_case(b"XX") {
                holds.replace(Holds::Anything).is_some()
            } else if option.eq_ignore_ascii_case(b"IFEQ") {
                let value = options.next().ok_or_else(syntax_error)?;
                holds.replace(Holds::Value(value.clone())).is_some()
            } else if option.eq_ignore_ascii_case(b"GET") {
                std::mem::replace(&mut returns_previous, true)
            } else {
                return Err(unsupported());
            };
            if is_repeated {
                return Err(syntax_error());
            }
        }
        match holds {
            // What an `XX` that was made replaced is not known here.
            Some(Holds::Anything) | None if returns_previous => Err(unsupported()),
            Some(holds) => Ok(Some(Self {
                holds,
                returns_previous,
            })),
            None => Ok(None),
        }
    }

    /// What the key held before a `SET` that was made, for the reply to
    /// `GET`, if it was given: the condition says it.
    fn previous(&self) -> Option<Option<Vec<u8>>> {
        self.returns_previous.then(|| match &self.holds {
            Holds::Value(value) => Some(value.clone()),
            Holds::Nothing | Holds::Anything => None,
        })
    }
}

/// The words Valkey answers a command it cannot read with.
fn syntax_error() -> Reply {
    Reply::Error("ERR syntax error".to_owned())
}

fn unsupported() -> Reply {
    Reply::Error(
        "ERR SET options other than NX, XX and IFEQ, and GET with NX or IFEQ, are not supported"
            .to_owned(),
    )
}

/// A `SET` with a precondition, answered once it is written or refused.
pub(super) struct Conditional {
    write: Write,
    /// What the key held if it was set, if `GET` was given: nothing,
    /// or the comparison value.
    previous: Option<Option<Vec<u8>>>,
}

enum Write {
    Commit(Pending),
    Put(PendingPut),
}

impl Conditional {
    /// The reply, if the write has been made or refused, without
    /// waiting. It is given once.
    pub(super) fn poll(&mut self) -> Option<Reply> {
        let answer = match &mut self.write {
            Write::Commit(commit) => commit.poll()?.map(drop),
            Write::Put(put) => put.poll()?,
        };
        Some(reply(answer, self.previous.take()))
    }
}

fn reply(answer: Result<(), StoreError>, previous: Option<Option<Vec<u8>>>) -> Reply {
    match (answer, previous) {
        (Ok(()), None) => Reply::Simple("OK"),
        (Ok(()), Some(previous)) => Reply::Bulk(previous),
        (Err(StoreError::NotEqual { .. }), None) => Reply::Bulk(None),
        (Err(StoreError::NotEqual { held, .. }), Some(_)) => {
            Reply::Bulk(held.map(|held| held.to_vec()))
        }
        (Err(error), _) => set_reply::<()>(Err(error)),
    }
}

impl Server {
    /// As [`Server::set`], for a `SET` made only if the key holds what
    /// `condition` says. It is never answered before it is on disk,
    /// also to a plain-async table (see `Writer::put_if`), so it is
    /// queued for the thread that writes whatever the table.
    pub(super) fn set_if(
        &self,
        key: &[u8],
        value: &[u8],
        condition: Condition,
        session: &Session,
    ) -> Step {
        let edits = vec![Edit {
            key: key.to_vec(),
            value: Some(value.to_vec()),
        }];
        let previous = condition.previous();
        let expected = Expected {
            key: key.to_vec(),
            holds: condition.holds,
        };
        let write = if self.reader.view().is_plain(key) {
            Write::Put(self.writer.put_if(edits, expected))
        } else {
            let provenance = session.provenance("SET");
            Write::Commit(
                self.writer
                    .send_if(&self.branch, edits, provenance, expected),
            )
        };
        Step::Conditional(Box::new(Conditional { write, previous }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(words: &[&str]) -> Vec<Vec<u8>> {
        words.iter().map(|word| word.as_bytes().to_vec()).collect()
    }

    #[test]
    fn a_set_without_options_has_no_condition() {
        let parsed = Condition::parse(&[]);

        assert!(matches!(parsed, Ok(None)));
    }

    #[test]
    fn ifeq_and_get_are_read_in_either_order_and_any_case() {
        for words in [&["ifeq", "a", "Get"][..], &["GET", "IFEQ", "a"]] {
            let parsed = Condition::parse(&options(words));

            let Ok(Some(condition)) = parsed else {
                panic!("{words:?} is a condition");
            };
            assert_eq!(condition.holds, Holds::Value(b"a".to_vec()));
            assert!(condition.returns_previous);
        }
    }

    #[test]
    fn nx_expects_nothing_and_xx_anything() {
        for (word, holds) in [("nx", Holds::Nothing), ("XX", Holds::Anything)] {
            let parsed = Condition::parse(&options(&[word]));

            let Ok(Some(condition)) = parsed else {
                panic!("{word} is a condition");
            };
            assert_eq!(condition.holds, holds);
            assert_eq!(condition.previous(), None);
        }
    }

    #[test]
    fn get_after_a_set_that_was_made_is_what_the_condition_said_the_key_held() {
        for (words, previous) in [
            (&["NX", "GET"][..], None),
            (&["GET", "IFEQ", "a"], Some(b"a".to_vec())),
        ] {
            let parsed = Condition::parse(&options(words));

            let Ok(Some(condition)) = parsed else {
                panic!("{words:?} is a condition");
            };
            assert_eq!(condition.previous(), Some(previous));
        }
    }

    #[test]
    fn two_conditions_are_a_syntax_error_and_get_with_xx_is_not_taken() {
        for (words, error) in [
            (&["NX", "XX"][..], "ERR syntax error"),
            (&["IFEQ", "a", "NX"], "ERR syntax error"),
            (&["XX", "GET"], "ERR SET options other than NX"),
            (&["GET"], "ERR SET options other than NX"),
        ] {
            let parsed = Condition::parse(&options(words));

            let Err(Reply::Error(message)) = parsed else {
                panic!("{words:?} is refused");
            };
            assert!(message.starts_with(error), "{words:?}: {message}");
        }
    }

    #[test]
    fn a_comparison_value_may_be_a_word_that_names_an_option() {
        let parsed = Condition::parse(&options(&["IFEQ", "GET"]));

        let Ok(Some(condition)) = parsed else {
            panic!("GET is the comparison value here");
        };
        assert_eq!(condition.holds, Holds::Value(b"GET".to_vec()));
        assert!(!condition.returns_previous);
    }
}
