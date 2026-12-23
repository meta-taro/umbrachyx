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
//! The reads are asked without the store and off the writers' turn: the
//! newest from memory, the older from the log on disk. A page looks at
//! no more than [`LOOKED_AT_ONCE`] reads.

use std::io;

use serde_json::{Value, json};

use crate::log::Read;
use crate::report::shown;
use crate::store::KeptReads;

/// Reads in a page unless asked otherwise, and the most in one.
pub const DEFAULT_LIMIT: usize = 100;
pub const MAX_LIMIT: usize = 1000;

/// The most reads one page looks at: about a second's reads at the
/// fastest measured, and some tens of megabytes read from the log when
/// they are not held.
pub const LOOKED_AT_ONCE: u64 = 1 << 20;

/// The operations recorded for a listing whose recorded key is where it
/// began, or a pattern; any other listing covers every key.
pub const SCAN: &str = "SCAN";
pub const CELLS: &str = "UMBRA.CELLS";
/// A person's question about the reads: listed under its holder, and
/// never as having read a key.
pub const READS: &str = "UMBRA.READS";

/// Whether `operation` asks about the reads: such a read is listed under
/// its holder, never as having returned a key.
pub fn asks_about_reads(operation: &str) -> bool {
    operation.starts_with(READS) || operation.starts_with("reads")
}

/// What a read to be recorded was, before who made it and when: the
/// same for every command and tool that reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOf<'a> {
    pub operation: &'a str,
    pub at: &'a str,
    pub to: Option<&'a str>,
    pub key: &'a [u8],
    pub listed: Option<usize>,
    pub refused: bool,
}

impl<'a> ReadOf<'a> {
    /// A read of one key on `at`.
    pub fn key(operation: &'a str, at: &'a str, key: &'a [u8]) -> Self {
        Self {
            operation,
            at,
            to: None,
            key,
            listed: None,
            refused: false,
        }
    }

    /// A listing on `at` that asked for `key` (a prefix, a pattern, where
    /// it began, or nothing) and returned `listed`.
    pub fn listing(operation: &'a str, at: &'a str, key: &'a [u8], listed: usize) -> Self {
        Self {
            listed: Some(listed),
            ..Self::key(operation, at, key)
        }
    }

    /// A diff from `from` to `to` that returned `listed` keys.
    pub fn diff(operation: &'a str, from: &'a str, to: &'a str, listed: usize) -> Self {
        Self {
            to: Some(to),
            ..Self::listing(operation, from, b"", listed)
        }
    }

    /// The same, refused by the token: nothing was read.
    pub fn refused(self) -> Self {
        Self {
            refused: true,
            listed: None,
            ..self
        }
    }

    /// The read as recorded, by `who` at `time`.
    pub fn by(self, who: &'a str, time: u64) -> Read<'a> {
        Read {
            who,
            time,
            at: self.at,
            to: self.to,
            operation: self.operation,
            key: self.key,
            listed: self
                .listed
                .map(|listed| u32::try_from(listed).unwrap_or(u32::MAX)),
            refused: self.refused,
        }
    }
}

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
        operation if asks_about_reads(operation) => false,
        _ => true,
    }
}

/// A page of the reads `question` wants, from the kept reads, which
/// answer without the store and read the older ones from the log. At most
/// [`LOOKED_AT_ONCE`] reads are looked at for one page, so a page may
/// hold fewer than asked, or none, with a `next` to go on from: the
/// work of one question is bounded whatever the log holds.
pub fn page(question: &Question, reads: &KeptReads) -> io::Result<Value> {
    let from = question.after.map_or(0, |after| after.saturating_add(1));
    let mut rows: Vec<Value> = Vec::new();
    let mut last = None;
    let walked = reads.walk(from, LOOKED_AT_ONCE, &mut |number, read| {
        last = Some(number);
        if question.wants(&read) {
            rows.push(row(number, &read));
        }
        rows.len() < question.limit
    })?;
    let next = walked.next.and(last);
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
