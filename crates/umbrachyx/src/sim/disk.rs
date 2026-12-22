//! An in-memory [`Storage`] that can crash.
//!
//! It keeps synced and unsynced bytes apart, so a test can throw away what a
//! power cut would lose, tear what was in flight, fail a sync, or flip a bit
//! in data that was already durable.

use std::collections::BTreeMap;
use std::io;

use super::rng::Rng;
use crate::log::Storage;

/// Disks write in sectors, and a power cut can leave each sector of an
/// unfinished write in any state, not only a clean prefix.
const SECTOR_LEN: usize = 512;

/// Out of 100: what a power cut leaves in each sector of an unsynced write.
const SECTOR_KEPT_PERCENT: u64 = 80;
const SECTOR_ZEROED_PERCENT: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncFault {
    /// The sync fails and the unsynced bytes are gone, the way Linux may drop
    /// dirty pages after a writeback error.
    DropPending,
    /// The sync fails and the bytes stay unsynced: power was cut while the
    /// sync was in flight.
    KeepPending,
}

/// What the disk durably holds and what the process currently sees are kept
/// apart. Appends and truncates change only what is seen; a sync makes it
/// durable. A process crash keeps what is seen (the kernel still has it); a
/// power cut keeps only what is durable, plus whatever of the unsynced change
/// the disk happened to write.
///
/// A disk made with [`SimStorage::reserving`] is a file whose space was
/// reserved and zeroed ahead of the records, as the server's log is: it
/// reads back with zeros after what was written, up to the next multiple
/// of the reserve, so a write a power cut tore sits in front of zeros
/// rather than at the end of the file.
#[derive(Debug, Default, Clone)]
pub struct SimStorage {
    durable: Vec<u8>,
    current: Vec<u8>,
    next_sync_fault: Option<SyncFault>,
    /// Zero when nothing is reserved.
    reserve: usize,
    /// The bases of a compacted log, by the records each stands for. Each
    /// is put in place whole by a rename, so a crash leaves it or not.
    bases: BTreeMap<u64, Vec<u8>>,
    /// How many more renames go through before the process dies in the
    /// next, if it is to: what a crash between the steps of a compaction
    /// leaves.
    renames_left: Option<usize>,
}

impl SimStorage {
    /// What the disk holds after a power cut: the synced bytes, plus the
    /// first `torn` bytes of whatever had been appended since.
    pub fn crash(&self, torn: usize) -> Self {
        let pending = self.appended_since_sync().unwrap_or_default();
        let kept = torn.min(pending.len());
        self.holding([self.durable.as_slice(), &pending[..kept]].concat())
    }

    /// An empty disk that reads back zeros up to the next multiple of
    /// `reserve` bytes.
    pub fn reserving(reserve: usize) -> Self {
        Self {
            reserve,
            ..Self::default()
        }
    }

    /// A disk like this one that durably holds `bytes`.
    fn holding(&self, bytes: Vec<u8>) -> Self {
        Self {
            reserve: self.reserve,
            bases: self.bases.clone(),
            ..Self::with_bytes(bytes)
        }
    }

    /// Lets `renames` more renames through, and has the process die
    /// instead of making the one after.
    pub fn die_after_renames(&mut self, renames: usize) {
        self.renames_left = Some(renames);
    }

    /// What the disk holds once the process died: everything a rename put
    /// in place, and only what was synced of the rest.
    pub fn after_dying(&self) -> Self {
        Self {
            renames_left: None,
            ..self.crash(0)
        }
    }

    /// Whether the rename about to be made goes through.
    fn rename(&mut self) -> io::Result<()> {
        match &mut self.renames_left {
            Some(0) => Err(io::Error::other("the process died before the rename")),
            Some(left) => {
                *left -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// The bases on the disk, by the records each stands for.
    pub fn base_records(&self) -> Vec<u64> {
        self.bases.keys().copied().collect()
    }

    /// A power cut. Bytes appended since the last sync are cut at a random
    /// length and each sector of what is left is kept, zeroed or filled with
    /// garbage. A truncate since the last sync either happened or did not.
    pub fn power_cut(&self, rng: &mut Rng) -> Self {
        let Some(pending) = self.appended_since_sync() else {
            let survivor = if rng.percent(50) {
                &self.durable
            } else {
                &self.current
            };
            return self.holding(survivor.clone());
        };
        let cut = rng.below(pending.len() as u64 + 1) as usize;
        let mut torn = pending[..cut].to_vec();
        let mut start = 0;
        while start < torn.len() {
            // Sectors are aligned to the file, not to the start of the write.
            let offset = self.durable.len() + start;
            let end = (start + SECTOR_LEN - offset % SECTOR_LEN).min(torn.len());
            let roll = rng.below(100);
            if roll >= SECTOR_KEPT_PERCENT + SECTOR_ZEROED_PERCENT {
                torn[start..end].copy_from_slice(&rng.bytes(end - start));
            } else if roll >= SECTOR_KEPT_PERCENT {
                torn[start..end].fill(0);
            }
            start = end;
        }
        self.holding([self.durable.as_slice(), &torn].concat())
    }

    /// The process dies but the machine does not: everything written stays
    /// readable, and nothing becomes more durable than it was.
    pub fn process_crash(&self) -> Self {
        Self {
            durable: self.durable.clone(),
            current: self.current.clone(),
            next_sync_fault: None,
            reserve: self.reserve,
            bases: self.bases.clone(),
            renames_left: None,
        }
    }

    /// Bytes appended since the last sync, or `None` if the file was cut
    /// shorter than its durable length since then.
    fn appended_since_sync(&self) -> Option<&[u8]> {
        self.current
            .starts_with(&self.durable)
            .then(|| &self.current[self.durable.len()..])
    }

    pub fn fail_next_sync(&mut self) {
        self.next_sync_fault = Some(SyncFault::DropPending);
    }

    pub fn fault_next_sync(&mut self, fault: SyncFault) {
        self.next_sync_fault = Some(fault);
    }

    /// Takes back a fault no sync used, so it cannot hit a later one.
    pub fn clear_sync_fault(&mut self) {
        self.next_sync_fault = None;
    }

    /// Flip one bit on the disk: damage after acknowledgement. Only for a
    /// disk fresh from a power cut, where what is seen is what is durable.
    pub fn flip_bit(&mut self, bit: usize) {
        debug_assert_eq!(self.durable, self.current);
        self.durable[bit / 8] ^= 1 << (bit % 8);
        self.current[bit / 8] ^= 1 << (bit % 8);
    }

    pub fn durable_len(&self) -> usize {
        self.durable.len()
    }

    /// Bytes that would not survive a power cut as they are seen now.
    pub fn pending_len(&self) -> usize {
        match self.appended_since_sync() {
            Some(pending) => pending.len(),
            None => self.current.len(),
        }
    }

    pub fn with_bytes(bytes: Vec<u8>) -> Self {
        Self {
            durable: bytes.clone(),
            current: bytes,
            next_sync_fault: None,
            reserve: 0,
            bases: BTreeMap::new(),
            renames_left: None,
        }
    }
}

impl Storage for SimStorage {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = self.current.clone();
        if self.reserve > 0 {
            bytes.resize(bytes.len().next_multiple_of(self.reserve), 0);
        }
        Ok(bytes)
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.current.extend_from_slice(bytes);
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        match self.next_sync_fault.take() {
            Some(SyncFault::DropPending) => {
                self.current = self.durable.clone();
                Err(io::Error::other(
                    "injected sync failure, unsynced bytes dropped",
                ))
            }
            Some(SyncFault::KeepPending) => Err(io::Error::other(
                "injected sync failure, power cut in flight",
            )),
            None => {
                self.durable = self.current.clone();
                Ok(())
            }
        }
    }

    /// Not durable until the next sync, like any other change. Cut past
    /// its end, the disk grows by zeros, as a file does: a reserving disk
    /// read them back already, and a log that found a record ending in
    /// them goes on after them. `Vec::truncate` alone left the disk
    /// shorter, and the next append went over the record's last bytes,
    /// which a reserved file on a real disk holds.
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        self.current.resize(len, 0);
        Ok(())
    }

    fn read_base(&mut self, records: u64) -> io::Result<Option<Vec<u8>>> {
        Ok(self.bases.get(&records).cloned())
    }

    fn write_base(&mut self, records: u64, bytes: &[u8]) -> io::Result<()> {
        self.rename()?;
        self.bases.insert(records, bytes.to_vec());
        Ok(())
    }

    fn remove_bases_except(&mut self, keep: u64) -> io::Result<()> {
        self.bases.retain(|&records, _| records == keep);
        Ok(())
    }

    /// Written beside, synced and renamed over: durable as a whole.
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.rename()?;
        self.durable = bytes.to_vec();
        self.current = bytes.to_vec();
        Ok(())
    }

    /// The same for every simulated log, so a seed gives the same bytes
    /// on every run.
    fn origin(&mut self) -> io::Result<([u8; 16], u64)> {
        Ok((*b"a simulated log.", 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk_with_pending(durable: usize, pending: usize) -> SimStorage {
        let mut disk = SimStorage::with_bytes(vec![0xD0; durable]);
        disk.append(&vec![0xAA; pending]).expect("appends");
        disk
    }

    #[test]
    fn power_cut_never_touches_durable_bytes() {
        let disk = disk_with_pending(700, 5_000);

        for seed in 0..200 {
            let mut after = disk.power_cut(&mut Rng::new(seed));
            let bytes = after.read_all().expect("reads");

            assert!(bytes.len() >= 700 && bytes.len() <= 5_700, "seed {seed}");
            assert!(bytes[..700].iter().all(|&b| b == 0xD0), "seed {seed}");
            assert_eq!(after.pending_len(), 0, "seed {seed}");
        }
    }

    #[test]
    fn power_cut_is_the_same_for_the_same_seed() {
        let disk = disk_with_pending(100, 3_000);

        let mut first = disk.power_cut(&mut Rng::new(7));
        let mut second = disk.power_cut(&mut Rng::new(7));

        assert_eq!(
            first.read_all().expect("reads"),
            second.read_all().expect("reads")
        );
    }

    #[test]
    fn power_cut_tears_sectors_out_of_order() {
        let disk = disk_with_pending(0, 8 * SECTOR_LEN);

        let is_zeroed_before_kept = (0..500).any(|seed| {
            let bytes = disk
                .power_cut(&mut Rng::new(seed))
                .read_all()
                .expect("reads");
            let sectors: Vec<&[u8]> = bytes.chunks(SECTOR_LEN).collect();
            sectors
                .windows(2)
                .any(|pair| pair[0].iter().all(|&b| b == 0) && pair[1].iter().all(|&b| b == 0xAA))
        });

        assert!(
            is_zeroed_before_kept,
            "only clean prefixes were ever produced"
        );
    }

    #[test]
    fn truncate_is_not_durable_until_synced() {
        let mut disk = SimStorage::with_bytes(vec![1; 100]);
        disk.truncate(40).expect("truncates");

        let lengths: Vec<usize> = (0..50)
            .map(|seed| disk.power_cut(&mut Rng::new(seed)).durable_len())
            .collect();
        disk.sync().expect("syncs");

        assert!(
            lengths.contains(&100) && lengths.contains(&40),
            "{lengths:?}"
        );
        assert_eq!(disk.power_cut(&mut Rng::new(0)).durable_len(), 40);
    }

    #[test]
    fn process_crash_keeps_unsynced_bytes_readable_but_not_durable() {
        let disk = disk_with_pending(10, 20);

        let mut after = disk.process_crash();

        assert_eq!(after.read_all().expect("reads").len(), 30);
        assert_eq!(after.pending_len(), 20);
    }

    #[test]
    fn a_reserving_disk_reads_zeros_after_what_was_written_through_crashes() {
        let mut disk = SimStorage::reserving(1_000);
        disk.append(&[0xAA; 1_500]).expect("appends");

        let seen = disk.read_all().expect("reads");
        let mut after_cut = disk.power_cut(&mut Rng::new(3));
        let cut = after_cut.read_all().expect("reads");
        let mut after_crash = disk.process_crash();

        assert_eq!(seen.len(), 2_000);
        assert!(seen[..1_500].iter().all(|&b| b == 0xAA));
        assert!(seen[1_500..].iter().all(|&b| b == 0));
        assert_eq!(cut.len() % 1_000, 0, "the reserve outlives a power cut");
        assert_eq!(after_crash.read_all().expect("reads"), seen);
    }

    #[test]
    fn sync_fault_keep_pending_leaves_bytes_unsynced() {
        let mut disk = disk_with_pending(0, 10);
        disk.fault_next_sync(SyncFault::KeepPending);

        let result = disk.sync();

        assert!(result.is_err());
        assert_eq!(disk.pending_len(), 10);
        assert_eq!(disk.durable_len(), 0);
    }

    /// As a file does, cut to a length past its end: it is longer by
    /// zeros, which a reserving disk already read back, and what comes
    /// next goes after them.
    #[test]
    fn a_disk_cut_past_its_end_grows_by_zeros() {
        for mut disk in [SimStorage::default(), SimStorage::reserving(1_024)] {
            disk.append(&[1, 2, 3]).expect("appends");

            disk.truncate(5).expect("cuts");
            disk.append(&[9]).expect("appends");

            let bytes = disk.read_all().expect("reads");
            assert_eq!(&bytes[..6], &[1, 2, 3, 0, 0, 9]);
        }
    }

    /// A record whose last bytes are zeros, torn by a power cut just
    /// before them on a disk reserved ahead: the zeros the reserve holds
    /// are those bytes, so the record is whole, and the log goes on
    /// after it rather than over its end.
    #[test]
    fn a_record_ending_in_zeros_the_reserve_holds_is_not_written_over() {
        use crate::log::{Edit, Log, Record};

        let ends_in_zeros = Record::Puts(vec![Edit {
            key: b"k".to_vec(),
            value: Some(vec![7, 0, 0]),
        }]);
        let next = Record::Puts(vec![Edit {
            key: b"n".to_vec(),
            value: Some(vec![8]),
        }]);
        let (log, _) = Log::open(SimStorage::reserving(1_024)).expect("opens");
        let mut disk = log.into_storage();
        let frame = crate::log::record::encode(&ends_in_zeros).expect("encodes");
        assert_eq!(&frame[frame.len() - 2..], &[0, 0]);
        disk.append(&frame).expect("appends");
        // Power is cut with all of the frame but its last two zeros on
        // the disk.
        let torn = disk.crash(frame.len() - 2);

        let (mut log, records) = Log::open(torn).expect("opens");
        assert_eq!(records, vec![ends_in_zeros.clone()]);
        log.append(&next).expect("appends");
        let (_, records) = Log::open(log.into_storage().process_crash()).expect("opens again");

        assert_eq!(records, vec![ends_in_zeros, next]);
    }
}
