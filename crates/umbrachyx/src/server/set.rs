//! `SET` with a precondition: `SET key value IFEQ comparison-value`,
//! as Valkey 8.1 takes it, alone or with `GET`.
//!
//! The key is set only if it holds the comparison value, and a key that
//! holds nothing is not set. The reply is `OK`, or nil if the key was
//! not set. With `GET` it is what the key held before instead, set or
//! not, or nil if it held nothing: the key was set if that is the
//! comparison value, and what comes back otherwise is the value to try
//! again from.
//!
//! The serving thread does not compare: a write another connection
//! queued could land between its look and its write. The comparison
//! goes with the write to the thread that applies writes, and is made
//! there, in order with every other write (see `Writer::send_if`).

use super::resp::Reply;
use super::session::Session;
use super::{Server, Step, set_reply};
use crate::log::Edit;
use crate::store::{Expected, Pending, PendingPut, StoreError};

/// What the options of a `SET` ask for.
pub(super) struct Condition {
    /// The comparison value of `IFEQ`.
    expected: Vec<u8>,
    /// Whether `GET` was given.
    returns_previous: bool,
}

impl Condition {
    /// The options after the key and the value of a `SET`: `None` if
    /// there are none, and an error for any this server does not take.
    pub(super) fn parse(options: &[Vec<u8>]) -> Result<Option<Self>, Reply> {
        let mut expected = None;
        let mut returns_previous = false;
        let mut options = options.iter();
        while let Some(option) = options.next() {
            let is_repeated = if option.eq_ignore_ascii_case(b"IFEQ") {
                let value = options.next().ok_or_else(syntax_error)?;
                expected.replace(value.clone()).is_some()
            } else if option.eq_ignore_ascii_case(b"GET") {
                std::mem::replace(&mut returns_previous, true)
            } else {
                return Err(unsupported());
            };
            if is_repeated {
                return Err(syntax_error());
            }
        }
        match expected {
            Some(expected) => Ok(Some(Self {
                expected,
                returns_previous,
            })),
            None if returns_previous => Err(unsupported()),
            None => Ok(None),
        }
    }
}

/// The words Valkey answers a command it cannot read with.
fn syntax_error() -> Reply {
    Reply::Error("ERR syntax error".to_owned())
}

fn unsupported() -> Reply {
    Reply::Error("ERR SET options other than IFEQ, and GET with it, are not supported".to_owned())
}

/// A `SET` with a precondition, answered once it is written or refused.
pub(super) struct Conditional {
    write: Write,
    /// The comparison value, if `GET` was given: what the key held if
    /// it was set.
    previous: Option<Vec<u8>>,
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

fn reply(answer: Result<(), StoreError>, previous: Option<Vec<u8>>) -> Reply {
    match (answer, previous) {
        (Ok(()), None) => Reply::Simple("OK"),
        (Ok(()), Some(expected)) => Reply::Bulk(Some(expected)),
        (Err(StoreError::NotEqual { .. }), None) => Reply::Bulk(None),
        (Err(StoreError::NotEqual { held, .. }), Some(_)) => {
            Reply::Bulk(held.map(|held| held.to_vec()))
        }
        (Err(error), _) => set_reply::<()>(Err(error)),
    }
}

impl Server {
    /// As [`Server::set`], for a `SET` made only if the key holds what
    /// `condition` names. It is never answered before it is on disk,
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
        let previous = condition
            .returns_previous
            .then(|| condition.expected.clone());
        let expected = Expected {
            key: key.to_vec(),
            value: condition.expected,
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
            assert_eq!(condition.expected, b"a");
            assert!(condition.returns_previous);
        }
    }

    #[test]
    fn a_comparison_value_may_be_a_word_that_names_an_option() {
        let parsed = Condition::parse(&options(&["IFEQ", "GET"]));

        let Ok(Some(condition)) = parsed else {
            panic!("GET is the comparison value here");
        };
        assert_eq!(condition.expected, b"GET");
        assert!(!condition.returns_previous);
    }
}
