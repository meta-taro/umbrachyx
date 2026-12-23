//! Reads made under a capability token, from the moment they are noted
//! to the log, and kept afterwards to be asked about (see "Reads are
//! recorded" in `docs/decisions.md`).
//!
//! A read is answered without waiting for its record. The record is held
//! here until the next record the store writes for a write, which carries
//! it in the same frame, or until [`Store::sync_reads`] writes it alone:
//! whoever runs the store calls that within [`READS_SYNC_WITHIN`] of the
//! first read held. So a crash loses only reads not yet synced, never a
//! write, and never a read the log was synced with.
//!
//! Every read the log holds is kept in memory, as commits are, encoded as
//! the log holds it, so that a person who may approve everything can ask
//! who read a key, or what a holder read.

use std::time::Duration;

use super::{Clock, Store, StoreError};
use crate::log::reads::{decode_entry, entries};
use crate::log::{MAX_PAYLOAD_LEN, Read, ReadBatch, Record, Storage};

/// The longest a read's record is held before it is synced, when nothing
/// written carries it sooner: what a crash can lose of the reads. A
/// write that comes while the reads alone are being synced waits behind
/// that sync, so this also bounds how often that happens: ten times a
/// second at most, and never while writes are coming, which carry the
/// reads themselves.
pub const READS_SYNC_WITHIN: Duration = Duration::from_millis(100);

/// The most bytes of reads held and not yet in the log. A read that would
/// pass it is refused unanswered rather than answered unrecorded: only a
/// log that has stopped taking records, or one far behind, holds so many.
/// Well under a record's limit, so they always fit in one of their own.
pub const MAX_PENDING_READS_LEN: usize = 16 * 1024 * 1024;
const _: () = assert!(MAX_PENDING_READS_LEN < MAX_PAYLOAD_LEN / 2);

/// The longest one read's record may be, its holder, branch and key
/// counted. A key or a name longer than that is refused unanswered: the
/// MCP session takes messages of up to a megabyte, and a read must never
/// fill what the log is allowed to hold ahead of it.
pub const MAX_READ_LEN: usize = 64 * 1024;

/// What a record of reads adds to the record it is written with, beyond
/// the reads themselves: the version, the kind, the count and the
/// length of the reads.
const WITH_READS_OVERHEAD: usize = 2 + 4 + 4;

/// Every read the log holds, oldest first, as the log encodes them: a
/// read that shares its holder, branch and operation with the one before
/// takes its time, its key and its count, and the run they share is
/// found by the read that started it.
#[derive(Debug, Default)]
pub struct KeptReads {
    bytes: Vec<u8>,
    /// Where each read starts in `bytes`.
    starts: Vec<usize>,
    /// The number of each read that starts a run, and where it is.
    runs: Vec<(u64, usize)>,
}

impl KeptReads {
    /// How many reads are kept. Reads are numbered from 0 in the order
    /// the log holds them.
    pub fn len(&self) -> u64 {
        self.starts.len() as u64
    }

    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// The bytes the reads take in memory, their places included.
    pub fn memory(&self) -> usize {
        self.bytes.len()
            + self.starts.len() * std::mem::size_of::<usize>()
            + self.runs.len() * std::mem::size_of::<(u64, usize)>()
    }

    /// The read numbered `number`.
    pub fn get(&self, number: u64) -> Option<Read<'_>> {
        let start = *self.starts.get(usize::try_from(number).ok()?)?;
        let run = self
            .runs
            .partition_point(|&(first, _)| first <= number)
            .checked_sub(1)?;
        let run = decode_entry(&self.bytes[self.runs[run].1..])?.run?;
        decode_entry(&self.bytes[start..]).map(|entry| entry.read(run))
    }

    /// Keeps every read of `reads`, after the ones kept already.
    fn keep(&mut self, reads: &ReadBatch) {
        let base = self.bytes.len();
        self.bytes.extend_from_slice(reads.bytes());
        for (at, _, entry) in entries(reads.bytes()) {
            let number = self.starts.len() as u64;
            if entry.run.is_some() {
                self.runs.push((number, base + at));
            }
            self.starts.push(base + at);
        }
    }
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// Holds `read` for the log, to be written with the next record or by
    /// [`Store::sync_reads`]. Refused, and the read is not to be answered,
    /// if it cannot be: the log takes no more records, or holds as many
    /// reads ahead of it as it may. A store that holds current values
    /// only is a replica's, writes nothing of its own, and refuses.
    pub fn note_read(&mut self, read: &Read<'_>) -> Result<(), StoreError> {
        if self.current_only {
            return Err(StoreError::ReadOnReplica);
        }
        if ReadBatch::longest_len(read) > MAX_READ_LEN {
            return Err(StoreError::ReadTooLarge);
        }
        if self.log.is_poisoned() || self.pending_reads.byte_len() >= MAX_PENDING_READS_LEN {
            return Err(StoreError::ReadNotRecorded);
        }
        // Into the reads held, so that a run of them names its holder once.
        self.pending_reads.push(read);
        Ok(())
    }

    /// Holds for the log reads already answered, noted by whoever serves
    /// the store: they are moved here, behind the ones held, whatever
    /// their number, since they were answered.
    pub(crate) fn hold_answered_reads(&mut self, reads: &mut ReadBatch) {
        if !self.current_only {
            self.pending_reads.append(reads);
        }
        *reads = ReadBatch::default();
    }

    /// Whether the log takes no more records: a read noted now could
    /// never be written.
    pub(crate) fn refuses_records(&self) -> bool {
        self.log.is_poisoned()
    }

    /// Whether reads were answered whose records the log does not hold.
    pub fn has_pending_reads(&self) -> bool {
        !self.pending_reads.is_empty()
    }

    /// Writes the reads held, with the puts held if there are any, and
    /// returns once they are durable. Nothing held writes nothing.
    pub fn sync_reads(&mut self) -> Result<(), StoreError> {
        if self.pending_reads.is_empty() {
            return Ok(());
        }
        if self.has_unsynced_puts() {
            return self.sync_puts();
        }
        self.write_reads_alone()
    }

    /// Every read the log holds.
    pub fn reads(&self) -> &KeptReads {
        &self.kept_reads
    }

    /// `record`, of `len` bytes, carrying the reads held, which go in the
    /// same frame when it has room and in one of their own before it
    /// otherwise. None held leaves it as it is.
    pub(super) fn with_pending_reads(
        &mut self,
        record: Record,
        len: usize,
    ) -> Result<Record, StoreError> {
        if self.pending_reads.is_empty() {
            return Ok(record);
        }
        if len + WITH_READS_OVERHEAD + self.pending_reads.byte_len() > MAX_PAYLOAD_LEN {
            self.write_reads_alone()?;
            return Ok(record);
        }
        let reads = std::mem::take(&mut self.pending_reads);
        Ok(Record::with_reads(reads, record))
    }

    /// Keeps the reads of a record the log now holds.
    pub(super) fn keep_reads_of(&mut self, record: &Record) {
        if let Some(reads) = record.reads().filter(|_| !self.current_only) {
            self.kept_reads.keep(reads);
        }
    }

    fn write_reads_alone(&mut self) -> Result<(), StoreError> {
        let record = Record::Reads(std::mem::take(&mut self.pending_reads));
        if let Err(error) = self.log.append(&record) {
            if let Record::Reads(reads) = record {
                self.put_back_reads(reads);
            }
            return Err(error.into());
        }
        self.keep_reads_of(&record);
        Ok(())
    }

    /// Holds again, ahead of any noted since, the reads of a record the
    /// log refused: they were answered, and are still not on disk.
    pub(super) fn put_back_reads(&mut self, mut reads: ReadBatch) {
        reads.append(&mut self.pending_reads);
        self.pending_reads = reads;
    }

    /// How many bytes of reads the store holds for the log.
    pub(crate) fn pending_reads_len(&self) -> usize {
        self.pending_reads.byte_len()
    }
}

#[cfg(test)]
mod tests {
    use crate::log::Read;
    use crate::sim::SimStorage;
    use crate::sim::disk::SyncFault;
    use crate::store::{MAIN_BRANCH, Provenance, Store, StoreError, SystemClock};

    fn read(key: &str) -> Read<'_> {
        Read {
            who: "agent:support",
            time: 1,
            at: MAIN_BRANCH,
            to: None,
            operation: "GET",
            key: key.as_bytes(),
            listed: None,
            refused: false,
        }
    }

    /// A record the log refused leaves its reads held, as answered and
    /// not on disk, whether they were alone or with a write.
    #[test]
    fn reads_a_refused_record_carried_are_held_again() {
        for with_a_write in [false, true] {
            let mut store = Store::open(SimStorage::default(), SystemClock).expect("opens");
            store.note_read(&read("player/1/gems")).expect("noted");
            store.storage_mut().fault_next_sync(SyncFault::DropPending);

            let written = if with_a_write {
                let edit = crate::log::Edit {
                    key: b"player/1/gems".to_vec(),
                    value: Some(b"1".to_vec()),
                };
                let by = Provenance {
                    who: "ops".to_owned(),
                    why: "test".to_owned(),
                    approved_by: None,
                };
                store.commit(MAIN_BRANCH, vec![edit], by).map(drop)
            } else {
                store.sync_reads()
            };

            assert!(matches!(written, Err(StoreError::Log(_))), "{written:?}");
            assert!(store.has_pending_reads(), "with a write: {with_a_write}");
            assert!(store.reads().is_empty());
        }
    }
}
