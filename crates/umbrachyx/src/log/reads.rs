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
//! One read is `who | time: u64 LE | at | operation | key | listed`, each
//! text or key a field (`len: u32 LE | bytes`) and `listed` an optional
//! `u32 LE`, as other records write their optional fields.

use super::record::{ABSENT, Cursor, PRESENT, push_field};

/// One read, its text and key borrowed from where it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Read<'a> {
    /// The token's holder, as the token names it.
    pub who: &'a str,
    /// Microseconds since the Unix epoch.
    pub time: u64,
    /// The branch read, or the revisions a diff compared.
    pub at: &'a str,
    /// The command or tool, such as `GET` or `history`.
    pub operation: &'a str,
    /// The key read, or what a listing asked for: a prefix, a pattern or
    /// where it started. Empty for a listing of everything the token
    /// reads.
    pub key: &'a [u8],
    /// For a listing, how many keys or entries it returned.
    pub listed: Option<u32>,
}

/// Reads one after another, encoded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ReadBatch {
    count: u32,
    bytes: Vec<u8>,
}

impl ReadBatch {
    /// Encodes `read` at the end. A field longer than `u32` is cut, and
    /// the record that carries it is refused for its size.
    pub fn push(&mut self, read: &Read<'_>) {
        push_field(&mut self.bytes, read.who.as_bytes());
        self.bytes.extend_from_slice(&read.time.to_le_bytes());
        push_field(&mut self.bytes, read.at.as_bytes());
        push_field(&mut self.bytes, read.operation.as_bytes());
        push_field(&mut self.bytes, read.key);
        match read.listed {
            None => self.bytes.push(ABSENT),
            Some(listed) => {
                self.bytes.push(PRESENT);
                self.bytes.extend_from_slice(&listed.to_le_bytes());
            }
        }
        self.count = self.count.saturating_add(1);
    }

    /// Moves every read of `other` to the end of this one.
    pub fn append(&mut self, other: &mut Self) {
        self.bytes.append(&mut other.bytes);
        self.count = self.count.saturating_add(other.count);
        other.count = 0;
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
        let mut rest = self.bytes.as_slice();
        std::iter::from_fn(move || {
            let (read, len) = decode_one(rest)?;
            rest = &rest[len..];
            Some(read)
        })
    }

    /// The encoded reads, for a record.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Reads that `bytes` hold, `count` of them and nothing else, or
    /// `None` if they do not decode so.
    pub(super) fn decoded(count: u32, bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes;
        for _ in 0..count {
            let (_, len) = decode_one(rest)?;
            rest = &rest[len..];
        }
        rest.is_empty().then(|| Self {
            count,
            bytes: bytes.to_vec(),
        })
    }
}

/// The read at the start of `bytes`, and how many bytes it takes.
pub fn decode_one(bytes: &[u8]) -> Option<(Read<'_>, usize)> {
    let mut cursor = Cursor { rest: bytes };
    let who = std::str::from_utf8(cursor.field()?).ok()?;
    let time = cursor.u64()?;
    let at = std::str::from_utf8(cursor.field()?).ok()?;
    let operation = std::str::from_utf8(cursor.field()?).ok()?;
    let key = cursor.field()?;
    let listed = match cursor.byte()? {
        ABSENT => None,
        PRESENT => {
            let mut word = [0; 4];
            word.copy_from_slice(cursor.take(4)?);
            Some(u32::from_le_bytes(word))
        }
        _ => return None,
    };
    let read = Read {
        who,
        time,
        at,
        operation,
        key,
        listed,
    };
    Some((read, bytes.len() - cursor.rest.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(key: &'static [u8], listed: Option<u32>) -> Read<'static> {
        Read {
            who: "agent:support",
            time: 1_800_000_000_000_000,
            at: "agent/support",
            operation: "GET",
            key,
            listed,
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
    }
}
