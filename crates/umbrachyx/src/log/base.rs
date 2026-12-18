//! A base: what a compacted log's records before its first file come to,
//! as one file of its own (see "Compaction" in `docs/decisions.md`).
//!
//! `magic: 8 | version: u32 LE | log id: 16 | records: u64 LE | chain: 32 |
//! crc32: u32 LE`, then each entry as `number: u64 LE | frame`, the frame
//! as the log writes one, then `entries: u64 LE | blake3: 32` over every
//! byte before it.
//!
//! The header says which log the base is of and how many of its records
//! it stands for, with the chain over them, so that a log file that begins
//! at that record can check it was cut from the same log. Each entry keeps
//! the number its record had in the log: an erasure is placed by it. The
//! hash at the end covers the whole file, so a base cut short, or one in
//! which an entry was lost, is told apart from a whole one.

use super::header::{ID_LEN, LogId};
use super::record::{self, Next, Record};
use super::{Chain, LogError};

const MAGIC: [u8; 8] = *b"UMBRABAS";
const VERSION: u32 = 1;
const HEADER_LEN: usize = 8 + 4 + ID_LEN + 8 + 32 + 4;
const TRAILER_LEN: usize = 8 + 32;
const NUMBER_LEN: usize = 8;

/// What a base says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseHeader {
    pub id: LogId,
    /// How many of the log's records the base stands for.
    pub records: u64,
    /// The chain over those records.
    pub chain: Chain,
}

/// A base, read and checked.
#[derive(Debug)]
pub struct Base {
    pub header: BaseHeader,
    /// Each record the base keeps, with its number in the log.
    pub entries: Vec<(u64, Record)>,
}

/// The bytes of a base holding `entries`, in order.
pub fn encode(header: &BaseHeader, entries: &[(u64, Record)]) -> Result<Vec<u8>, LogError> {
    let mut bytes = Vec::with_capacity(HEADER_LEN);
    bytes.extend_from_slice(&MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&header.id);
    bytes.extend_from_slice(&header.records.to_le_bytes());
    bytes.extend_from_slice(&header.chain);
    let crc = crc32fast::hash(&bytes);
    bytes.extend_from_slice(&crc.to_le_bytes());
    for (number, entry) in entries {
        bytes.extend_from_slice(&number.to_le_bytes());
        bytes.extend_from_slice(&record::encode(entry)?);
    }
    let hash = *blake3::hash(&bytes).as_bytes();
    bytes.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&hash);
    Ok(bytes)
}

fn damaged(reason: &'static str) -> LogError {
    LogError::Corrupt { offset: 0, reason }
}

/// Reads a base, refusing one that is not whole or does not check out.
pub fn decode(bytes: &[u8]) -> Result<Base, LogError> {
    if bytes.len() < HEADER_LEN + TRAILER_LEN || bytes[..8] != MAGIC {
        return Err(damaged("not a base"));
    }
    let version = u32::from_le_bytes(word(&bytes[8..12]));
    if version != VERSION {
        return Err(LogError::NewerFormat { version });
    }
    let crc = u32::from_le_bytes(word(&bytes[HEADER_LEN - 4..HEADER_LEN]));
    if crc32fast::hash(&bytes[..HEADER_LEN - 4]) != crc {
        return Err(damaged("the base's header does not check out"));
    }
    let body_end = bytes.len() - TRAILER_LEN;
    let trailer = &bytes[body_end..];
    if blake3::hash(&bytes[..body_end]).as_bytes()[..] != trailer[8..] {
        return Err(damaged("the base is not whole"));
    }
    let count = u64::from_le_bytes(long(&trailer[..8]));
    let mut id = [0; ID_LEN];
    id.copy_from_slice(&bytes[12..12 + ID_LEN]);
    let at = 12 + ID_LEN;
    let records = u64::from_le_bytes(long(&bytes[at..at + 8]));
    let mut chain = [0; 32];
    chain.copy_from_slice(&bytes[at + 8..at + 40]);
    let entries = decode_entries(&bytes[HEADER_LEN..body_end], records)?;
    if entries.len() as u64 != count {
        return Err(damaged("the base holds another number of entries"));
    }
    Ok(Base {
        header: BaseHeader { id, records, chain },
        entries,
    })
}

/// Each entry in `body`, whose numbers must rise and stay below `records`.
fn decode_entries(mut body: &[u8], records: u64) -> Result<Vec<(u64, Record)>, LogError> {
    let mut entries = Vec::new();
    let mut last: Option<u64> = None;
    while !body.is_empty() {
        let number = body
            .get(..NUMBER_LEN)
            .map(|bytes| u64::from_le_bytes(long(bytes)))
            .ok_or_else(|| damaged("an entry of the base cut short"))?;
        if number >= records || last.is_some_and(|last| number < last) {
            return Err(damaged("an entry of the base out of place"));
        }
        let rest = &body[NUMBER_LEN..];
        let len = match record::next_frame(rest) {
            Ok(Next::Frame(len)) => len,
            Ok(Next::Short) => return Err(damaged("an entry of the base cut short")),
            Err(reason) => return Err(damaged(reason)),
        };
        let entry = record::decode_frame(&rest[..len])
            .ok_or_else(|| damaged("an entry of the base does not decode"))?;
        entries.push((number, entry));
        last = Some(number);
        body = &rest[len..];
    }
    Ok(entries)
}

fn word(bytes: &[u8]) -> [u8; 4] {
    let mut word = [0; 4];
    word.copy_from_slice(bytes);
    word
}

fn long(bytes: &[u8]) -> [u8; 8] {
    let mut long = [0; 8];
    long.copy_from_slice(bytes);
    long
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{Edit, Erase};

    fn header() -> BaseHeader {
        BaseHeader {
            id: [7; ID_LEN],
            records: 10,
            chain: [9; 32],
        }
    }

    fn entries() -> Vec<(u64, Record)> {
        vec![
            (
                2,
                Record::Erase(Erase {
                    subject: b"player/1".to_vec(),
                    key_fingerprint: [1; 8],
                    who: "ops".to_owned(),
                    why: "asked".to_owned(),
                    approved_by: None,
                    time: 5,
                }),
            ),
            (
                9,
                Record::Puts(vec![Edit {
                    key: b"session/1".to_vec(),
                    value: Some(b"on".to_vec()),
                }]),
            ),
        ]
    }

    #[test]
    fn a_base_reads_back_as_it_was_written() {
        let bytes = encode(&header(), &entries()).unwrap();
        let base = decode(&bytes).unwrap();
        assert_eq!(base.header, header());
        assert_eq!(base.entries, entries());
    }

    #[test]
    fn a_base_cut_short_anywhere_is_refused() {
        let bytes = encode(&header(), &entries()).unwrap();
        for len in 0..bytes.len() {
            assert!(decode(&bytes[..len]).is_err(), "cut at {len}");
        }
    }

    #[test]
    fn a_flipped_bit_anywhere_is_refused() {
        let bytes = encode(&header(), &entries()).unwrap();
        for at in 0..bytes.len() {
            let mut flipped = bytes.clone();
            flipped[at] ^= 0x10;
            assert!(decode(&flipped).is_err(), "flipped at {at}");
        }
    }

    #[test]
    fn an_entry_numbered_past_the_records_it_stands_for_is_refused() {
        let mut header = header();
        header.records = 9;
        let bytes = encode(&header, &entries()).unwrap();
        assert!(decode(&bytes).is_err());
    }
}
