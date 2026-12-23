//! One simulated run of reads recorded under a token: reads noted, then
//! carried by the next commit or put, or synced alone, with failed syncs,
//! process crashes and power cuts, all chosen by a seed.
//!
//! The promises, checked at every step and after every restart:
//! - the store keeps exactly the reads the log holds, in the order noted;
//! - whatever happens, the log opens again;
//! - what comes back is the reads noted up to some moment, never one
//!   noted after it, and never fewer than the log held before the crash:
//!   a crash keeps every read that was synced, and loses only reads that
//!   were not;
//! - a read is never what makes a write fail, and a write that comes back
//!   brings every read noted before it.

use super::disk::{SimStorage, SyncFault};
use super::rng::Rng;
use super::store_run::{SimClock, provenance};
use crate::log::{Edit, Engine, LogError, Read};
use crate::store::{MAIN_BRANCH, Request, Store, StoreError};

const STEPS: usize = 96;
/// Out of 100, per step. The rest cut power or crash the process.
const READ_PERCENT: u64 = 50;
const COMMIT_PERCENT: u64 = 15;
const EARLY_PUT_PERCENT: u64 = 10;
const SYNC_READS_PERCENT: u64 = 10;
const SYNC_PUTS_PERCENT: u64 = 5;
const PROCESS_CRASH_PERCENT: u64 = 5;
/// Out of 100, per write that syncs.
const SYNC_FAULT_PERCENT: u64 = 10;
/// Some reads are listings, which say how many keys they returned.
const LISTING_PERCENT: u64 = 20;
const KEY_SPACE: u64 = 40;
const EARLY_TABLE: &str = "cache";

type SimStore = Store<SimStorage, SimClock>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub trace: Vec<String>,
    pub noted: usize,
    /// Writes that carried reads into the log, and syncs of reads alone.
    pub carried: usize,
    pub synced_alone: usize,
    pub restarts: usize,
    /// Restarts that lost reads never synced, and how many.
    pub restarts_that_lost: usize,
    pub lost: usize,
    /// Interrupted writes whose reads came back, and whose did not.
    pub in_flight_kept: usize,
    pub in_flight_lost: usize,
}

struct Run {
    rng: Rng,
    store: SimStore,
    /// The key of every read noted since the log was opened, after the
    /// ones it came back with, in order.
    noted: Vec<Vec<u8>>,
    outcome: Outcome,
}

pub fn run(seed: u64) -> Result<Outcome, String> {
    let mut rng = Rng::new(seed);
    let clock = SimClock::new(&mut rng);
    let mut store = Store::open(SimStorage::default(), clock)
        .map_err(|e| format!("empty store fails to open: {e}"))?;
    store
        .declare_table(EARLY_TABLE.as_bytes(), Engine::PlainAsync, provenance(0))
        .map_err(|e| format!("declaring {EARLY_TABLE} fails: {e}"))?;
    let mut run = Run {
        rng,
        store,
        noted: Vec::new(),
        outcome: Outcome::default(),
    };
    for step in 0..STEPS {
        run.step(step)?;
        run.check_kept(step)?;
    }
    Ok(run.outcome)
}

impl Run {
    fn step(&mut self, step: usize) -> Result<(), String> {
        let mut roll = self.rng.below(100);
        let mut is = |percent: u64| {
            let chosen = roll < percent;
            roll = roll.saturating_sub(percent);
            chosen
        };
        if is(READ_PERCENT) {
            return self.read(step);
        }
        if is(EARLY_PUT_PERCENT) {
            // Answered before it is on disk: it writes nothing, and the
            // reads wait with it.
            let requests = vec![Request::Put(vec![self.edit(EARLY_TABLE)])];
            return match self.store.write_requests(requests, true) {
                Ok(_) => Ok(()),
                Err(e) => Err(format!("step {step}: a put answered early failed: {e}")),
            };
        }
        let write = if is(COMMIT_PERCENT) {
            Write::Commit(self.edit("player"))
        } else if is(SYNC_READS_PERCENT) {
            Write::SyncReads
        } else if is(SYNC_PUTS_PERCENT) {
            Write::SyncPuts
        } else {
            let power = !is(PROCESS_CRASH_PERCENT);
            return self.restart(step, power, false);
        };
        self.write(step, write)
    }

    fn read(&mut self, step: usize) -> Result<(), String> {
        let key = format!("player/{:02}/gems", self.rng.below(KEY_SPACE)).into_bytes();
        let listed = self
            .rng
            .percent(LISTING_PERCENT)
            .then(|| self.rng.below(1_000) as u32);
        let read = Read {
            who: "agent:support",
            time: self.rng.next_u64(),
            at: "agent/support",
            to: None,
            operation: if listed.is_some() { "SCAN" } else { "GET" },
            key: &key,
            listed,
            refused: false,
        };
        let records = self.store.log_records();
        self.store
            .note_read(&read)
            .map_err(|e| format!("step {step}: a read was not noted: {e}"))?;
        if self.store.log_records() != records {
            return Err(format!("step {step}: noting a read wrote to the log"));
        }
        self.noted.push(key);
        self.outcome.noted += 1;
        Ok(())
    }

    /// A write that syncs, sometimes with its sync made to fail.
    fn write(&mut self, step: usize, write: Write) -> Result<(), String> {
        let had_reads = self.store.has_pending_reads();
        let syncs = match write {
            Write::Commit(_) => true,
            Write::SyncReads => had_reads,
            Write::SyncPuts => self.store.has_unsynced_puts(),
        };
        let fault = (syncs && self.rng.percent(SYNC_FAULT_PERCENT)).then(|| {
            if self.rng.percent(50) {
                SyncFault::KeepPending
            } else {
                SyncFault::DropPending
            }
        });
        if let Some(fault) = fault {
            self.store.storage_mut().fault_next_sync(fault);
        }
        let name = write.name();
        let written = match write {
            Write::Commit(edit) => self
                .store
                .commit(MAIN_BRANCH, vec![edit], provenance(step))
                .map(drop),
            Write::SyncReads => self.store.sync_reads(),
            Write::SyncPuts => self.store.sync_puts(),
        };
        match (written, fault) {
            (Ok(()), None) => {
                if had_reads && syncs && self.store.has_pending_reads() {
                    return Err(format!("step {step}: {name} left reads behind"));
                }
                if had_reads && !self.store.has_pending_reads() {
                    self.outcome.carried += usize::from(name != "sync reads");
                    self.outcome.synced_alone += usize::from(name == "sync reads");
                }
                Ok(())
            }
            (Err(StoreError::Log(LogError::Io(_))), Some(fault)) => {
                self.trace(step, format!("{name}: sync fault {fault:?}"));
                if self.store.note_read(&self.any_read()).is_ok() {
                    return Err(format!("step {step}: a read was noted after a failure"));
                }
                let power = fault == SyncFault::DropPending || self.rng.percent(50);
                self.restart(step, power, had_reads && fault == SyncFault::KeepPending)
            }
            (result, fault) => Err(format!(
                "step {step}: {name} with fault {fault:?} returned {result:?}"
            )),
        }
    }

    /// The store keeps the reads its log holds: the first of those noted,
    /// in order.
    fn check_kept(&self, step: usize) -> Result<(), String> {
        let kept = kept(&self.store);
        if !self.noted.starts_with(&kept) {
            return Err(format!(
                "step {step}: the store keeps reads that were not noted, or not in order"
            ));
        }
        if self.store.has_pending_reads() != (kept.len() < self.noted.len()) {
            return Err(format!("step {step}: the store forgot reads it was noted"));
        }
        Ok(())
    }

    fn restart(&mut self, step: usize, power: bool, in_flight: bool) -> Result<(), String> {
        let synced = kept(&self.store).len();
        let disk = if power {
            self.store.storage_mut().power_cut(&mut self.rng)
        } else {
            self.store.storage_mut().process_crash()
        };
        let clock = SimClock::new(&mut self.rng);
        self.store = Store::open(disk, clock)
            .map_err(|e| format!("step {step}: store fails to reopen: {e}"))?;
        self.outcome.restarts += 1;
        let back = kept(&self.store);
        if !self.noted.starts_with(&back) {
            return Err(format!(
                "step {step}: the reads that came back are not those noted up to a moment"
            ));
        }
        if back.len() < synced {
            return Err(format!(
                "step {step}: {} synced reads came back of {synced}",
                back.len()
            ));
        }
        if in_flight {
            if back.len() > synced {
                self.outcome.in_flight_kept += 1;
            } else {
                self.outcome.in_flight_lost += 1;
            }
        }
        let lost = self.noted.len() - back.len();
        self.outcome.lost += lost;
        self.outcome.restarts_that_lost += usize::from(lost > 0);
        self.noted = back;
        self.trace(step, format!("restart: lost {lost} reads never synced"));
        Ok(())
    }

    fn edit(&mut self, table: &str) -> Edit {
        Edit {
            key: format!("{table}/{:02}", self.rng.below(KEY_SPACE)).into_bytes(),
            value: Some(self.rng.next_u64().to_le_bytes().to_vec()),
        }
    }

    fn any_read(&self) -> Read<'static> {
        Read {
            who: "agent:support",
            time: 0,
            at: MAIN_BRANCH,
            to: None,
            operation: "GET",
            key: b"player/00/gems",
            listed: None,
            refused: false,
        }
    }

    fn trace(&mut self, step: usize, event: String) {
        self.outcome.trace.push(format!("{step}: {event}"));
    }
}

enum Write {
    Commit(Edit),
    SyncReads,
    SyncPuts,
}

impl Write {
    fn name(&self) -> &'static str {
        match self {
            Self::Commit(_) => "commit",
            Self::SyncReads => "sync reads",
            Self::SyncPuts => "sync puts",
        }
    }
}

/// The key of every read the store keeps, in order.
fn kept(store: &SimStore) -> Vec<Vec<u8>> {
    let reads = store.reads();
    (0..reads.len())
        .filter_map(|number| reads.get(number))
        .map(|read| read.key.to_vec())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEEDS_ENV: &str = "UMBRACHYX_SEEDS";
    const QUICK_SEEDS: u64 = 300;
    const FULL_SEEDS: u64 = 10_000;

    fn run_seeds(seeds: u64) -> Outcome {
        let mut total = Outcome::default();
        for seed in 0..seeds {
            let outcome = run(seed).unwrap_or_else(|error| {
                panic!(
                    "seed {seed}: {error}\nreplay: UMBRACHYX_SEED={seed} cargo test -p umbrachyx \
                     --lib sim::reads_run::tests::replay_seed -- --ignored --exact --nocapture"
                )
            });
            total.noted += outcome.noted;
            total.carried += outcome.carried;
            total.synced_alone += outcome.synced_alone;
            total.restarts += outcome.restarts;
            total.restarts_that_lost += outcome.restarts_that_lost;
            total.lost += outcome.lost;
            total.in_flight_kept += outcome.in_flight_kept;
            total.in_flight_lost += outcome.in_flight_lost;
        }
        total
    }

    #[test]
    fn same_seed_runs_the_same_way() {
        assert_eq!(run(42), run(42));
    }

    /// The promises are only tested if the faults happen.
    #[test]
    fn faults_actually_happen() {
        let total = run_seeds(QUICK_SEEDS);

        assert!(total.noted >= 10_000, "{total:?}");
        assert!(total.carried >= 1_000, "{total:?}");
        assert!(total.synced_alone >= 500, "{total:?}");
        assert!(total.restarts >= 1_000, "{total:?}");
        assert!(total.restarts_that_lost >= 300, "{total:?}");
        assert!(total.in_flight_kept >= 10, "{total:?}");
        assert!(total.in_flight_lost >= 10, "{total:?}");
    }

    #[test]
    #[ignore = "10,000 seeds; run with --ignored"]
    fn ten_thousand_seeds() {
        let seeds = std::env::var(SEEDS_ENV)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(FULL_SEEDS);
        let total = run_seeds(seeds);
        println!(
            "reads, {seeds} seeds: {} reads noted, carried into the log by {} writes and \
             synced alone {} times, {} restarts, {} of them lost reads never synced ({} in \
             all, never a synced one); interrupted writes brought their reads back {} times \
             and lost them {}",
            total.noted,
            total.carried,
            total.synced_alone,
            total.restarts,
            total.restarts_that_lost,
            total.lost,
            total.in_flight_kept,
            total.in_flight_lost,
        );
    }

    #[test]
    #[ignore = "replays UMBRACHYX_SEED"]
    fn replay_seed() {
        let Some(seed) = std::env::var("UMBRACHYX_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
        else {
            panic!("set UMBRACHYX_SEED");
        };
        let outcome = run(seed).unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        for line in outcome.trace {
            println!("{line}");
        }
    }
}
