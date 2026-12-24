//! Cutting a log at its last record (see "Compaction" in
//! `docs/decisions.md`): every record so far becomes a base, which keeps
//! each key's last put and every other record as it was, and the log goes
//! on in a file that begins after it.

use std::collections::BTreeMap;

use super::base::{self, BaseHeader};
use super::header::Header;
use super::record::{self, Edit, Record};
use super::{Log, LogError, Storage};

/// The last puts are written this many bytes of edits at a time, well
/// under what one record may hold.
const PUTS_PER_RECORD: usize = 16 * 1024 * 1024;

/// Each key's last put, a removal as `None`.
type LastPuts = BTreeMap<Vec<u8>, Option<Vec<u8>>>;

/// What a compaction did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compacted {
    /// How many records the base stands for: all the log held.
    pub records: u64,
    /// How many of them the base keeps as they were.
    pub kept: u64,
    /// How many keys' last puts it keeps.
    pub keys: u64,
    /// The base's bytes.
    pub base_len: u64,
}

/// Compacts the log in `storage`, which nothing else may have open, and
/// returns what it did, or `None` if nothing was written since the log
/// was last cut.
///
/// The base is put in place first, then the log's file is replaced by
/// one that begins after it: until that replacement, the log is as it
/// was and needs no base; after it, the base is there. Bases from
/// before are removed last, when nothing names them.
pub fn compact<S: Storage>(storage: S) -> Result<Option<Compacted>, LogError> {
    compact_returning(storage).1
}

/// As [`compact`], handing back the storage once the base is to be put in
/// place, whatever happens after: what a crash between the steps left is
/// on it.
fn compact_returning<S: Storage>(storage: S) -> (Option<S>, Result<Option<Compacted>, LogError>) {
    let (log, base, done) = match cut(storage) {
        Ok(Some(cut)) => cut,
        Ok(None) => return (None, Ok(None)),
        Err(error) => return (None, Err(error)),
    };
    let file = Header {
        first_record: done.records,
        chain_before: base.0.chain,
        id: log.id(),
        created: log.created(),
    };
    let mut storage = log.into_storage();
    let switched = storage
        .write_base(done.records, &base.1)
        .and_then(|()| storage.replace(&file.encode()))
        .and_then(|()| storage.remove_bases_except(done.records));
    (
        Some(storage),
        switched.map(|()| Some(done)).map_err(LogError::from),
    )
}

/// Reads the whole log and works out its base: the header and bytes of
/// it, and what it will have done. `None` if nothing was written since
/// the log was last cut.
#[allow(clippy::type_complexity)]
fn cut<S: Storage>(
    storage: S,
) -> Result<Option<(Log<S>, (BaseHeader, Vec<u8>), Compacted)>, LogError> {
    let (mut log, recorded) = Log::open_lazily(storage)?;
    let mut entries = Vec::new();
    let mut last_puts: LastPuts = BTreeMap::new();
    for item in recorded {
        let (number, record) = item?;
        let (kept, puts) = split(record);
        note_puts(&mut last_puts, puts);
        if let Some(kept) = kept {
            entries.push((number, kept));
        }
    }
    log.settle()?;
    let records = log.records();
    if records == log.first_record() {
        return Ok(None);
    }
    let chain = log.chain_at(records)?.ok_or(LogError::Corrupt {
        offset: 0,
        reason: "the log could not say its own chain",
    })?;
    let kept = entries.len() as u64;
    let keys = last_puts.len() as u64;
    entries.extend(puts_records(last_puts).map(|puts| (records - 1, puts)));
    let header = BaseHeader {
        id: log.id(),
        records,
        chain,
    };
    let bytes = base::encode(&header, &entries)?;
    let done = Compacted {
        records,
        kept,
        keys,
        base_len: bytes.len() as u64,
    };
    Ok(Some((log, (header, bytes), done)))
}

/// What the base keeps of `record` as it was, and the puts it held, of
/// which the base keeps only each key's last. A batch's commits are kept
/// as a group, and reads, which are not puts, are kept whatever they
/// were written with.
fn split(record: Record) -> (Option<Record>, Vec<Edit>) {
    match record {
        Record::Puts(puts) => (None, puts),
        Record::Batch { commits, puts } => (
            (!commits.is_empty()).then_some(Record::Group(commits)),
            puts,
        ),
        Record::WithReads { reads, record } => {
            let (kept, puts) = split(*record);
            let kept = match kept {
                Some(kept) => Record::with_reads(reads, kept),
                None => Record::Reads(reads),
            };
            (Some(kept), puts)
        }
        other => (Some(other), Vec::new()),
    }
}

/// Each put replaces what an earlier one to the same key said, a removal
/// included: the key was written, and which tables were is kept.
fn note_puts(last_puts: &mut LastPuts, puts: Vec<Edit>) {
    for edit in puts {
        last_puts.insert(edit.key, edit.value);
    }
}

/// The last puts as records of puts, each under [`PUTS_PER_RECORD`].
fn puts_records(last_puts: LastPuts) -> impl Iterator<Item = Record> {
    let mut records = Vec::new();
    let mut puts = Vec::new();
    let mut len = 0;
    for (key, value) in last_puts {
        let edit = Edit { key, value };
        let edit_len = record::edits_len(std::slice::from_ref(&edit));
        if !puts.is_empty() && len + edit_len > PUTS_PER_RECORD {
            records.push(Record::Puts(std::mem::take(&mut puts)));
            len = 0;
        }
        len += edit_len;
        puts.push(edit);
    }
    if !puts.is_empty() {
        records.push(Record::Puts(puts));
    }
    records.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{Commit, Engine, Erase, Read, ReadBatch, Table};
    use crate::sim::SimStorage;

    type ComesTo = (LastPuts, Vec<Record>);

    /// What a log comes to: each key's last put, and every other record
    /// in order, a batch's commits as a group. What compaction keeps.
    fn comes_to(records: Vec<Record>) -> ComesTo {
        let mut last_puts = BTreeMap::new();
        let mut others = Vec::new();
        for record in records {
            let (kept, puts) = split(record);
            note_puts(&mut last_puts, puts);
            others.extend(kept);
        }
        (last_puts, others)
    }

    fn put(key: &str, value: Option<&str>) -> Edit {
        Edit {
            key: key.as_bytes().to_vec(),
            value: value.map(|value| value.as_bytes().to_vec()),
        }
    }

    fn commit(value: &str) -> Commit {
        Commit {
            branch: "main".to_owned(),
            changes: vec![put("player/1/gems", Some(value))],
            who: "ops".to_owned(),
            why: "test".to_owned(),
            approved_by: None,
            time: 1,
            merged: None,
            once: None,
        }
    }

    fn reads(key: &str) -> ReadBatch {
        let mut reads = ReadBatch::default();
        reads.push(&Read {
            who: "agent:support",
            time: 3,
            at: "main",
            to: None,
            operation: "GET",
            key: key.as_bytes(),
            listed: None,
            refused: false,
        });
        reads
    }

    /// A log of puts overwritten, commits, a batch, an erasure, and reads
    /// alone and with puts.
    fn written(rounds: usize) -> SimStorage {
        let (mut log, _) = Log::open(SimStorage::default()).unwrap();
        log.append(&Record::Table(Table {
            name: b"sessions".to_vec(),
            engine: Engine::Plain,
            who: "ops".to_owned(),
            why: "test".to_owned(),
            approved_by: None,
            time: 1,
        }))
        .unwrap();
        for round in 0..rounds {
            let value = round.to_string();
            log.append(&Record::Puts(vec![
                put("sessions/1", Some(&value)),
                put("sessions/2", Some(&value)),
            ]))
            .unwrap();
            log.append(&Record::Commit(commit(&value))).unwrap();
        }
        log.append(&Record::Batch {
            commits: vec![commit("batch")],
            puts: vec![put("sessions/2", None)],
        })
        .unwrap();
        log.append(&Record::with_reads(
            reads("sessions/1"),
            Record::Puts(vec![put("sessions/1", Some("read"))]),
        ))
        .unwrap();
        log.append(&Record::Reads(reads("player/1/gems"))).unwrap();
        log.append(&Record::Erase(Erase {
            subject: b"player/1".to_vec(),
            key_fingerprint: [3; 8],
            who: "ops".to_owned(),
            why: "asked".to_owned(),
            approved_by: None,
            time: 2,
        }))
        .unwrap();
        log.into_storage()
    }

    fn opened(storage: SimStorage) -> (u64, ComesTo) {
        let (log, records) = Log::open(storage).unwrap();
        (log.records(), comes_to(records))
    }

    /// Compacts what `storage` holds, leaving on it what the compaction
    /// left, whether it finished or the process died on the way.
    fn compact_keeping(storage: &mut SimStorage) -> Result<Option<Compacted>, LogError> {
        let (left, result) = compact_returning(storage.clone());
        if let Some(left) = left {
            *storage = left;
        }
        result
    }

    fn compacted(mut storage: SimStorage) -> SimStorage {
        compact_keeping(&mut storage).unwrap();
        storage
    }

    #[test]
    fn a_process_that_dies_at_any_step_leaves_a_log_that_comes_to_the_same() {
        let before = opened(written(5));
        for renames in 0..2 {
            let mut storage = written(5);
            storage.die_after_renames(renames);
            assert!(
                compact_keeping(&mut storage).is_err(),
                "died after {renames}"
            );
            let mut left = storage.after_dying();
            assert_eq!(opened(left.clone()), before, "died after {renames}");
            // Run again, it finishes, and comes to the same.
            compact_keeping(&mut left).unwrap().expect("compacts");
            assert_eq!(opened(left.clone()), before, "again after {renames}");
            assert_eq!(left.base_records(), vec![before.0]);
        }
        let storage = compacted(written(5));
        assert_eq!(opened(storage.clone()), before);
        assert_eq!(storage.base_records(), vec![before.0]);
    }

    #[test]
    fn every_read_is_kept_whatever_it_was_written_with() {
        let storage = compacted(written(2));

        let (_, records) = Log::open(storage).unwrap();

        let keys: Vec<Vec<u8>> = records
            .iter()
            .filter_map(Record::reads)
            .flat_map(|reads| {
                reads
                    .iter()
                    .map(|read| read.key.to_vec())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(keys, [b"sessions/1".to_vec(), b"player/1/gems".to_vec()]);
    }

    #[test]
    fn a_compacted_log_takes_more_records_and_compacts_again() {
        let mut storage = compacted(written(5));
        let first = storage.base_records();
        let (mut log, _) = Log::open(storage).unwrap();
        log.append(&Record::Puts(vec![put("sessions/1", Some("later"))]))
            .unwrap();
        log.append(&Record::Commit(commit("later"))).unwrap();
        storage = log.into_storage();
        let before = opened(storage.clone());
        storage = compacted(storage);
        assert_ne!(storage.base_records(), first);
        assert_eq!(storage.base_records().len(), 1);
        assert_eq!(opened(storage.clone()), before);
        assert_eq!(compact_keeping(&mut storage).unwrap(), None);
    }

    #[test]
    fn records_before_the_cut_are_not_read_one_by_one() {
        let storage = compacted(written(3));
        let (mut log, _) = Log::open(storage).unwrap();
        let cut = log.first_record();
        assert!(cut > 0);
        assert_eq!(log.records(), cut);
        assert_eq!(log.chain_at(cut - 1).unwrap(), None);
        assert!(log.chain_at(cut).unwrap().is_some());
        assert!(log.read_after(cut - 1, 1024).unwrap().is_empty());
        assert_eq!(log.span(cut - 1, cut), None);
    }
}
