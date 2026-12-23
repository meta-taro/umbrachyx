//! The reads the log holds, for asking who read what: the newest kept in
//! memory, up to [`MAX_READS_IN_MEMORY`] bytes, and the older ones read
//! back from the log on disk when they are asked about.
//!
//! The reads of each record are one chunk, kept as the log encodes them,
//! with where the record is: a frame of the log's file, or an entry of
//! the base a compacted log begins after. Once the chunks held pass the
//! bound, the oldest are let go and only where they are is kept, about
//! forty bytes a record.
//!
//! Asking never holds the store: the chunks are behind a lock of their
//! own, held while the store keeps a chunk or a question picks the
//! chunks it will read, never while the disk is read. A storage that
//! cannot be read beside the store holds every read in memory.

use std::io;
use std::sync::{Arc, PoisonError, RwLock};

use crate::log::reads::entries;
use crate::log::record::decode_frame;
use crate::log::{LogReader, Read, ReadBatch, Record, base};

/// The most bytes of reads held in memory. Older reads are read from the
/// log when asked about. A `GET`'s read takes about 30 bytes, so this is
/// about the last million.
pub const MAX_READS_IN_MEMORY: usize = 32 * 1024 * 1024;

/// Where a record that carries reads is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// A frame of the log's file: where it starts, and how long it is.
    File { offset: u64, len: u64 },
    /// An entry of the base for the first `records` records.
    Base { records: u64, number: u64 },
}

#[derive(Debug)]
struct Chunk {
    /// The number of its first read.
    first: u64,
    count: u64,
    place: Place,
    /// Its reads as the log encodes them, while held.
    bytes: Option<Arc<Vec<u8>>>,
}

#[derive(Default)]
struct Kept {
    chunks: Vec<Chunk>,
    total: u64,
    /// Bytes of reads held, and the first chunk still held.
    held: usize,
    first_held: usize,
    reader: Option<Arc<dyn LogReader>>,
    bound: usize,
}

/// Every read the log holds, numbered from 0 in the order the log holds
/// them. Cheap to clone: every clone reads the same reads.
#[derive(Clone)]
pub struct KeptReads(Arc<RwLock<Kept>>);

impl std::fmt::Debug for KeptReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptReads")
            .field("len", &self.len())
            .finish()
    }
}

/// One read, owned: for a caller that keeps it past the question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRecord {
    pub who: String,
    pub time: u64,
    pub at: String,
    pub to: Option<String>,
    pub operation: String,
    pub key: Vec<u8>,
    pub listed: Option<u32>,
    pub refused: bool,
}

impl ReadRecord {
    fn of(read: &Read<'_>) -> Self {
        Self {
            who: read.who.to_owned(),
            time: read.time,
            at: read.at.to_owned(),
            to: read.to.map(str::to_owned),
            operation: read.operation.to_owned(),
            key: read.key.to_vec(),
            listed: read.listed,
            refused: read.refused,
        }
    }

    pub fn as_read(&self) -> Read<'_> {
        Read {
            who: &self.who,
            time: self.time,
            at: &self.at,
            to: self.to.as_deref(),
            operation: &self.operation,
            key: &self.key,
            listed: self.listed,
            refused: self.refused,
        }
    }
}

/// What a walk over the reads did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Walked {
    /// The number of the first read not looked at, if any is left.
    pub next: Option<u64>,
}

impl KeptReads {
    pub(crate) fn new(reader: Option<Arc<dyn LogReader>>) -> Self {
        Self(Arc::new(RwLock::new(Kept {
            reader,
            bound: MAX_READS_IN_MEMORY,
            ..Kept::default()
        })))
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Kept> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Kept> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many reads the log holds.
    pub fn len(&self) -> u64 {
        self.read().total
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes of reads held in memory.
    pub fn memory(&self) -> usize {
        self.read().held
    }

    /// Holds at most `bytes` of reads in memory from now on, for a test
    /// that cannot write [`MAX_READS_IN_MEMORY`] of them.
    #[doc(hidden)]
    pub fn hold_at_most(&self, bytes: usize) {
        let mut kept = self.write();
        kept.bound = bytes;
        kept.let_go();
    }

    /// Keeps the reads of the record at `place`.
    pub(crate) fn keep(&self, reads: &ReadBatch, place: Place) {
        if reads.is_empty() {
            return;
        }
        let mut kept = self.write();
        let first = kept.total;
        kept.total += reads.len() as u64;
        kept.held += reads.byte_len();
        kept.chunks.push(Chunk {
            first,
            count: reads.len() as u64,
            place,
            bytes: Some(Arc::new(reads.bytes().to_vec())),
        });
        kept.let_go();
    }

    /// The read numbered `number`, reading the log if it is not held.
    pub fn get(&self, number: u64) -> io::Result<Option<ReadRecord>> {
        let mut found = None;
        self.walk(number, 1, &mut |_, read| {
            found = Some(ReadRecord::of(&read));
            false
        })?;
        Ok(found)
    }

    /// Every read, oldest first: for a test, or a log known to be small.
    pub fn all(&self) -> io::Result<Vec<ReadRecord>> {
        let mut all = Vec::new();
        self.walk(0, u64::MAX, &mut |_, read| {
            all.push(ReadRecord::of(&read));
            true
        })?;
        Ok(all)
    }

    /// Hands `each` the reads numbered `from` on, oldest first, at most
    /// `at_most` of them, until it returns `false`. The chunks are chosen
    /// under the lock, and the ones not held are read from the log after
    /// it is let go.
    pub fn walk(
        &self,
        from: u64,
        at_most: u64,
        each: &mut dyn FnMut(u64, Read<'_>) -> bool,
    ) -> io::Result<Walked> {
        let (chunks, reader, total) = self.chunks_for(from, at_most);
        let end = from.saturating_add(at_most).min(total);
        for (first, count, place, bytes) in chunks {
            let bytes = match bytes {
                Some(bytes) => bytes,
                None => Arc::new(read_back(reader.as_deref(), place)?),
            };
            for (offset, (_, read, _)) in entries(&bytes).enumerate() {
                let number = first + offset as u64;
                if number < from {
                    continue;
                }
                if number >= end {
                    return Ok(Walked { next: Some(number) });
                }
                if !each(number, read) {
                    return Ok(Walked {
                        next: (number + 1 < total).then_some(number + 1),
                    });
                }
            }
            let _ = count;
        }
        Ok(Walked {
            next: (end < total).then_some(end),
        })
    }

    #[allow(clippy::type_complexity)]
    fn chunks_for(
        &self,
        from: u64,
        at_most: u64,
    ) -> (
        Vec<(u64, u64, Place, Option<Arc<Vec<u8>>>)>,
        Option<Arc<dyn LogReader>>,
        u64,
    ) {
        let kept = self.read();
        let start = kept
            .chunks
            .partition_point(|chunk| chunk.first + chunk.count <= from);
        let end = from.saturating_add(at_most);
        let chunks = kept.chunks[start..]
            .iter()
            .take_while(|chunk| chunk.first < end)
            .map(|chunk| (chunk.first, chunk.count, chunk.place, chunk.bytes.clone()))
            .collect();
        (chunks, kept.reader.clone(), kept.total)
    }
}

impl Kept {
    /// Lets go of the oldest chunks held until what is held is within the
    /// bound, if the log can be read beside the store. The newest is kept
    /// whatever its size.
    fn let_go(&mut self) {
        if self.reader.is_none() {
            return;
        }
        let newest = self.chunks.len().saturating_sub(1);
        while self.held > self.bound && self.first_held < newest {
            let chunk = &mut self.chunks[self.first_held];
            if let Some(bytes) = chunk.bytes.take() {
                self.held -= bytes.len();
            }
            self.first_held += 1;
        }
    }
}

/// The reads of the record at `place`, read from the log.
fn read_back(reader: Option<&dyn LogReader>, place: Place) -> io::Result<Vec<u8>> {
    let reader = reader.ok_or_else(|| gone("the log cannot be read beside the store"))?;
    let record = match place {
        Place::File { offset, len } => {
            let len = usize::try_from(len).map_err(|_| gone("a record too long"))?;
            decode_frame(&reader.read_at(offset, len)?).ok_or_else(|| gone("a frame"))?
        }
        Place::Base { records, number } => {
            let bytes = reader.read_base(records)?.ok_or_else(|| gone("the base"))?;
            let base = base::decode(&bytes).map_err(|_| gone("the base"))?;
            base.entries
                .into_iter()
                .find(|(at, _)| *at == number)
                .map(|(_, record)| record)
                .ok_or_else(|| gone("an entry of the base"))?
        }
    };
    match record {
        Record::Reads(reads) | Record::WithReads { reads, .. } => Ok(reads.bytes().to_vec()),
        _ => Err(gone("the reads of a record")),
    }
}

fn gone(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("reads kept on disk could not be read back: {what}"),
    )
}
