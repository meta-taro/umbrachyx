//! Reads made under a capability token, as the log holds them (see
//! "Reads are recorded" in `docs/decisions.md`): who read, when, on which
//! branch or revision, with which operation, and which key, or for a
//! listing what was asked and how many keys came back. Never a value.
//!
//! A run of reads is kept encoded, the bytes a frame carries, so that
//! noting one costs copying its fields and nothing more: no allocation of
//! its own, and nothing to encode again when the run is written. A read
//! is read back borrowed from those bytes.
//!
//! Reads come in runs from one holder, on one branch, with one
//! operation, so each read names those only when they differ from the
//! read before it in the same batch. One read is `tag: u8`, then, if the
//! tag is [`NEW_RUN`], `who | at | to | operation`, then `time: u64 LE |
//! key | flags: u8 | listed`; each text or key a field (`len: u32 LE |
//! bytes`), `to` an optional field as other records write theirs, and
//! `listed` a `u32 LE` there only when the flags say a listing. A batch
//! starts with a new run, so a record's reads read on their own.

use super::record::{ABSENT, Cursor, PRESENT, push_field};

/// The tag of a read that names its holder, branch and operation.
pub const NEW_RUN: u8 = 1;
/// The tag of a read that shares them with the read before it.
pub const SAME_RUN: u8 = 0;
/// A listing: how many it returned follows.
const LISTED: u8 = 1;
/// The token refused the read, and nothing was read.
const REFUSED: u8 = 2;

/// One read, its text and key borrowed from where it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Read<'a> {
    /// The token's holder, as the token names it.
    pub who: &'a str,
    /// Microseconds since the Unix epoch.
    pub time: u64,
    /// The branch read, or the first of the revisions a diff compared.
    pub at: &'a str,
    /// The second revision a diff compared.
    pub to: Option<&'a str>,
    /// The command or tool, such as `GET` or `history`.
    pub operation: &'a str,
    /// The key read, or what a listing asked for: a prefix, a pattern or
    /// where it started. Empty for a listing of everything the token
    /// reads.
    pub key: &'a [u8],
    /// For a listing, how many keys or entries it returned.
    pub listed: Option<u32>,
    /// The token refused it: nothing was read, and the key is what was
    /// asked for.
    pub refused: bool,
}

/// What a run of reads shares: who, where and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run<'a> {
    pub who: &'a str,
    pub at: &'a str,
    pub to: Option<&'a str>,
    pub operation: &'a str,
}

/// One read as encoded: the run it starts, if it starts one, and the
/// rest of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    pub run: Option<Run<'a>>,
    pub time: u64,
    pub key: &'a [u8],
    pub listed: Option<u32>,
    pub refused: bool,
    /// How many bytes it takes.
    pub len: usize,
}

impl<'a> Entry<'a> {
    /// The read, in `run` unless it starts its own.
    pub fn read(&self, run: Run<'a>) -> Read<'a> {
        let run = self.run.unwrap_or(run);
        Read {
            who: run.who,
            time: self.time,
            at: run.at,
            to: run.to,
            operation: run.operation,
            key: self.key,
            listed: self.listed,
            refused: self.refused,
        }
    }
}

/// Reads one after another, encoded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ReadBatch {
    count: u32,
    bytes: Vec<u8>,
    /// Where the read that started the last run is.
    last_run: Option<usize>,
}

impl ReadBatch {
    /// Encodes `read` at the end. A field longer than `u32` is cut, and
    /// the record that carries it is refused for its size.
    pub fn push(&mut self, read: &Read<'_>) {
        let run = Run {
            who: read.who,
            at: read.at,
            to: read.to,
            operation: read.operation,
        };
        let is_same = self
            .last_run
            .and_then(|at| decode_entry(&self.bytes[at..]))
            .is_some_and(|entry| entry.run == Some(run));
        if is_same {
            self.bytes.push(SAME_RUN);
        } else {
            self.last_run = Some(self.bytes.len());
            self.bytes.push(NEW_RUN);
            push_field(&mut self.bytes, run.who.as_bytes());
            push_field(&mut self.bytes, run.at.as_bytes());
            match run.to {
                None => self.bytes.push(ABSENT),
                Some(to) => {
                    self.bytes.push(PRESENT);
                    push_field(&mut self.bytes, to.as_bytes());
                }
            }
            push_field(&mut self.bytes, run.operation.as_bytes());
        }
        self.bytes.extend_from_slice(&read.time.to_le_bytes());
        push_field(&mut self.bytes, read.key);
        let flags =
            if read.listed.is_some() { LISTED } else { 0 } | if read.refused { REFUSED } else { 0 };
        self.bytes.push(flags);
        if let Some(listed) = read.listed {
            self.bytes.extend_from_slice(&listed.to_le_bytes());
        }
        self.count = self.count.saturating_add(1);
    }

    /// Moves every read of `other` to the end of this one. Its first read
    /// starts a run, so the bytes read on as they did.
    pub fn append(&mut self, other: &mut Self) {
        if other.is_empty() {
            return;
        }
        let shift = self.bytes.len();
        self.last_run = other.last_run.map(|at| at + shift);
        self.bytes.append(&mut other.bytes);
        self.count = self.count.saturating_add(other.count);
        *other = Self::default();
    }

    /// The most bytes `read` can take pushed onto a batch: when it starts
    /// a run.
    pub fn longest_len(read: &Read<'_>) -> usize {
        const FIELD: usize = 4;
        let to = read.to.map_or(1, |to| 1 + FIELD + to.len());
        1 + FIELD
            + read.who.len()
            + FIELD
            + read.at.len()
            + to
            + FIELD
            + read.operation.len()
            + 8
            + FIELD
            + read.key.len()
            + 1
            + 4
    }

    /// How many reads.
    pub fn len(&self) -> usize {
        self.count as usize
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The bytes the reads take in a record.
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    /// The reads, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = Read<'_>> {
        entries(&self.bytes).map(|(_, read, _)| read)
    }

    /// The encoded reads, for a record.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Reads that `bytes` hold, `count` of them and nothing else, the
    /// first starting a run, or `None` if they do not decode so.
    pub(super) fn decoded(count: u32, bytes: &[u8]) -> Option<Self> {
        let mut seen = 0;
        let mut end = 0;
        let mut last_run = None;
        for (at, _, entry) in entries(bytes) {
            seen += 1;
            end = at + entry.len;
            if entry.run.is_some() {
                last_run = Some(at);
            }
        }
        (seen == count && end == bytes.len()).then(|| Self {
            count,
            bytes: bytes.to_vec(),
            last_run,
        })
    }
}

/// Every read in `bytes`, with where it starts and as it is encoded,
/// until one does not decode or the first does not start a run.
pub fn entries(bytes: &[u8]) -> impl Iterator<Item = (usize, Read<'_>, Entry<'_>)> {
    let mut at = 0;
    let mut run: Option<Run<'_>> = None;
    std::iter::from_fn(move || {
        let entry = decode_entry(bytes.get(at..)?)?;
        run = entry.run.or(run);
        let read = entry.read(run?);
        let start = at;
        at += entry.len;
        Some((start, read, entry))
    })
}

/// The read at the start of `bytes`, as encoded.
pub fn decode_entry(bytes: &[u8]) -> Option<Entry<'_>> {
    let mut cursor = Cursor { rest: bytes };
    let run = match cursor.byte()? {
        SAME_RUN => None,
        NEW_RUN => Some(Run {
            who: std::str::from_utf8(cursor.field()?).ok()?,
            at: std::str::from_utf8(cursor.field()?).ok()?,
            to: match cursor.optional()? {
                None => None,
                Some(to) => Some(std::str::from_utf8(to).ok()?),
            },
            operation: std::str::from_utf8(cursor.field()?).ok()?,
        }),
        _ => return None,
    };
    let time = cursor.u64()?;
    let key = cursor.field()?;
    let flags = cursor.byte()?;
    if flags & !(LISTED | REFUSED) != 0 {
        return None;
    }
    let listed = match flags & LISTED {
        0 => None,
        _ => {
            let mut word = [0; 4];
            word.copy_from_slice(cursor.take(4)?);
            Some(u32::from_le_bytes(word))
        }
    };
    Some(Entry {
        run,
        time,
        key,
        listed,
        refused: flags & REFUSED != 0,
        len: bytes.len() - cursor.rest.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(key: &'static [u8], listed: Option<u32>) -> Read<'static> {
        Read {
            who: "agent:support",
            time: 1_800_000_000_000_000,
            at: "agent/support",
            to: None,
            operation: "GET",
            key,
            listed,
            refused: false,
        }
    }

    #[test]
    fn reads_come_back_as_they_were_pushed() {
        let reads = [read(b"player/42/gems", None), read(b"player/", Some(7))];
        let mut batch = ReadBatch::default();
        for one in &reads {
            batch.push(one);
        }

        let back: Vec<Read<'_>> = batch.iter().collect();

        assert_eq!(back, reads);
        assert_eq!(batch.len(), 2);
    }

    #[test]
    fn bytes_that_hold_fewer_or_more_reads_than_counted_do_not_decode() {
        let mut batch = ReadBatch::default();
        batch.push(&read(b"player/42/gems", None));
        let bytes = batch.bytes().to_vec();

        assert!(ReadBatch::decoded(1, &bytes).is_some());
        assert!(ReadBatch::decoded(2, &bytes).is_none());
        assert!(ReadBatch::decoded(0, &bytes).is_none());
        assert!(ReadBatch::decoded(1, &bytes[..bytes.len() - 1]).is_none());
    }

    #[test]
    fn a_run_of_reads_names_its_holder_branch_and_operation_once() {
        let mut one = ReadBatch::default();
        one.push(&read(b"player/42/gems", None));
        let mut run = one.clone();
        run.push(&read(b"player/43/gems", None));
        let mut other = one.clone();
        other.push(&Read {
            operation: "TTL",
            ..read(b"player/43/gems", None)
        });

        // Tag, time, key and flags: 1 + 8 + 4 + 14 + 1.
        assert_eq!(run.byte_len() - one.byte_len(), 28);
        assert!(other.byte_len() > run.byte_len());
        assert_eq!(other.iter().nth(1).map(|read| read.operation), Some("TTL"));
    }

    #[test]
    fn reads_that_start_without_a_run_do_not_decode() {
        let mut batch = ReadBatch::default();
        batch.push(&read(b"a", None));
        batch.push(&read(b"b", None));
        let bytes = batch.bytes().to_vec();
        let second = decode_entry(&bytes).expect("decodes").len;

        assert!(ReadBatch::decoded(1, &bytes[second..]).is_none());
        assert!(ReadBatch::decoded(2, &bytes).is_some());
    }

    #[test]
    fn appending_moves_every_read() {
        let mut first = ReadBatch::default();
        first.push(&read(b"a", None));
        let mut second = ReadBatch::default();
        second.push(&read(b"b", Some(0)));

        first.append(&mut second);

        assert!(second.is_empty());
        assert_eq!(
            first.iter().map(|r| r.key).collect::<Vec<_>>(),
            [b"a", b"b"]
        );
        // The appended run goes on: the next of its kind names nothing.
        let before = first.byte_len();
        first.push(&read(b"c", Some(1)));
        assert_eq!(first.byte_len() - before, 1 + 8 + 5 + 5);
    }
}
