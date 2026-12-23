//! Who read what, for a person who may approve everything: the reads the
//! log holds, asked for by key or by holder, a page at a time, oldest
//! first. The same answer over Redis (`UMBRA.READS`) and over MCP (the
//! `reads` tool).
//!
//! Asked by key, a page holds the reads of that key and every listing
//! that could have returned it: a `SCAN` whose pattern it matches (or
//! that had none), a walk of cells that went past it, and any other
//! listing, which the record does not narrow. A listing is recorded with
//! what it asked and how many keys it returned, not the keys themselves,
//! so a key's page says who may have seen it, never less.
//!
//! The reads are kept where commits are written, so each look at them
//! reads a bounded number of them, [`READ_AT_ONCE`], and a page is made
//! of as many looks as it takes.

use serde_json::{Value, json};

use crate::log::Read;
use crate::report::shown;
use crate::store::KeptReads;

/// Reads in a page unless asked otherwise, and the most in one.
pub const DEFAULT_LIMIT: usize = 100;
pub const MAX_LIMIT: usize = 1000;

/// The most reads one look reads to fill a page.
const READ_AT_ONCE: usize = 64 * 1024;

/// The operations recorded for a listing whose recorded key is where it
/// began, or a pattern; any other listing covers every key.
pub const SCAN: &str = "SCAN";
pub const CELLS: &str = "UMBRA.CELLS";
/// A person's question about the reads: listed under its holder, and
/// never as having read a key.
pub const READS: &str = "UMBRA.READS";

/// Whose reads, or of what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Key(Vec<u8>),
    Holder(String),
}

/// A question about the reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub asked: Asked,
    /// Only reads at or after this time, in microseconds since the Unix
    /// epoch.
    pub since: u64,
    /// Only reads numbered after this one: the `next` of the page before.
    pub after: Option<u64>,
    pub limit: usize,
}

impl Question {
    fn wants(&self, read: &Read<'_>) -> bool {
        read.time >= self.since
            && match &self.asked {
                Asked::Holder(who) => read.who == who,
                Asked::Key(key) => covers(read, key),
            }
    }
}

/// Whether `read` may have returned `key`.
pub fn covers(read: &Read<'_>, key: &[u8]) -> bool {
    if read.listed.is_none() {
        return read.key == key;
    }
    match read.operation {
        SCAN => read.key.is_empty() || crate::glob::matches(read.key, key),
        CELLS => key > read.key,
        READS => false,
        _ => true,
    }
}

/// What one look found: the reads wanted, as rows, and the number to go
/// on from if the page has room and more reads are kept.
pub struct Found {
    pub rows: Vec<Value>,
    pub resume: Option<u64>,
}

/// Looks at most [`READ_AT_ONCE`] reads from number `from` on, for at
/// most `room` that `question` wants.
pub fn look(reads: &KeptReads, question: &Question, from: u64, room: usize) -> Found {
    let end = reads.len().min(from.saturating_add(READ_AT_ONCE as u64));
    let mut rows = Vec::new();
    let mut number = from;
    while number < end && rows.len() < room {
        if let Some(read) = reads.get(number).filter(|read| question.wants(read)) {
            rows.push(row(number, &read));
        }
        number += 1;
    }
    let resume = (number < reads.len() && rows.len() < room).then_some(number);
    Found { rows, resume }
}

/// A page, made of as many looks as it takes: `ask` makes one look from
/// a number, for at most so many rows.
pub fn page<E>(
    question: &Question,
    mut ask: impl FnMut(u64, usize) -> Result<Found, E>,
) -> Result<Value, E> {
    let mut rows: Vec<Value> = Vec::new();
    let mut from = question.after.map_or(0, |after| after.saturating_add(1));
    loop {
        let found = ask(from, question.limit - rows.len())?;
        rows.extend(found.rows);
        match found.resume {
            Some(next) => from = next,
            None => break,
        }
    }
    let next = rows
        .last()
        .filter(|_| rows.len() == question.limit)
        .and_then(|row| row["number"].as_u64());
    let shown = |asked: &Asked| match asked {
        Asked::Key(key) => json!({"key": shown(Some(key))}),
        Asked::Holder(who) => json!({"holder": who}),
    };
    Ok(json!({
        "asked": shown(&question.asked),
        "reads": rows,
        "next": next,
    }))
}

fn row(number: u64, read: &Read<'_>) -> Value {
    json!({
        "number": number,
        "who": read.who,
        "time_us": read.time,
        "at": read.at,
        "to": read.to,
        "operation": read.operation,
        "key": shown(Some(read.key)),
        "listed": read.listed,
        "refused": read.refused,
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// A pattern an agent chose is matched where commits are written:
    /// one made to backtrack must cost no more than any other.
    #[test]
    fn a_recorded_pattern_made_to_backtrack_is_matched_at_once() {
        let read = listing(SCAN, b"*?*?*?*?*?*?*?*?*?*?*?*?*?*?x");
        let key = [b'a'; 30];
        let started = Instant::now();

        assert!(!covers(&read, &key));

        assert!(
            started.elapsed() < Duration::from_millis(50),
            "{:?}",
            started.elapsed()
        );
    }

    fn listing(operation: &'static str, key: &'static [u8]) -> Read<'static> {
        Read {
            who: "agent:support",
            time: 1,
            at: "main",
            to: None,
            operation,
            key,
            listed: Some(3),
            refused: false,
        }
    }

    #[test]
    fn a_key_is_covered_by_its_own_reads_and_the_listings_that_may_have_returned_it() {
        let get = Read {
            listed: None,
            operation: "GET",
            ..listing("GET", b"player/42/gems")
        };

        assert!(covers(&get, b"player/42/gems"));
        assert!(!covers(&get, b"player/43/gems"));
        assert!(covers(&listing(SCAN, b""), b"player/43/gems"));
        assert!(covers(&listing(SCAN, b"player/4*"), b"player/43/gems"));
        assert!(!covers(&listing(SCAN, b"guild/*"), b"player/43/gems"));
        assert!(covers(&listing(CELLS, b"player/40"), b"player/43/gems"));
        assert!(!covers(&listing(CELLS, b"player/50"), b"player/43/gems"));
        assert!(covers(&listing("UMBRA.DIFF", b""), b"player/43/gems"));
        assert!(!covers(
            &listing(READS, b"player/43/gems"),
            b"player/43/gems"
        ));
    }
}
