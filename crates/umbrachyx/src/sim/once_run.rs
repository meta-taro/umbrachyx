//! One simulated run of writers that send a write again when its answer
//! never came, each naming its writes with a `once`: failed syncs,
//! process crashes and power cuts between a write and its answer, and
//! writes sent again at random, all chosen by a seed.
//!
//! A write whose sync failed may be on the disk after the restart or
//! not; the writer cannot tell, and sends it again with its `once`. The
//! promises, checked after every step:
//! - every write answered is in the log exactly once: the branch holds
//!   one commit per `once` answered, and what those writes made it;
//! - a write sent again is answered with the commit it was answered
//!   with the first time, before and after restarts, also when it is
//!   sent twice in one group;
//! - another write under a `once` already used is refused and writes
//!   nothing.

use std::collections::BTreeMap;

use super::disk::{SimStorage, SyncFault};
use super::rng::Rng;
use super::store_run::SimClock;
use crate::log::{Edit, LogError};
use crate::store::{CommitId, CommitRequest, MAIN_BRANCH, Provenance, Store, StoreError};

const STEPS: usize = 64;
const BRANCH: &str = "agents";
const WRITERS: [&str; 2] = ["agent:a", "agent:b"];
/// Out of 100, per step: a new write, a write sent again, another write
/// under a `once` already used; the rest restart the store.
const NEW_PERCENT: u64 = 60;
const RESEND_PERCENT: u64 = 20;
const REUSE_PERCENT: u64 = 8;
/// Out of 100, per new write: its sync fails; then the store restarts,
/// from a power cut in half of those.
const SYNC_FAULT_PERCENT: u64 = 15;
/// Out of 100, per write sent again: in one group with itself.
const TWICE_IN_A_GROUP_PERCENT: u64 = 30;
/// Small, so writes keep overwriting each other's keys.
const KEY_SPACE: u64 = 16;
const MAX_EDITS: u64 = 3;
const REMOVE_PERCENT: u64 = 20;

type Model = BTreeMap<Vec<u8>, Vec<u8>>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub trace: Vec<String>,
    pub writes: usize,
    pub resends: usize,
    pub refused_reuses: usize,
    pub restarts: usize,
    /// Writes whose sync failed and that were found on the disk when
    /// sent again, and that were not and were written then.
    pub in_flight_kept: usize,
    pub in_flight_lost: usize,
}

/// One write as its writer keeps it, to send again.
#[derive(Debug, Clone)]
struct Write {
    who: &'static str,
    once: String,
    edits: Vec<Edit>,
}

impl Write {
    fn request(&self) -> CommitRequest {
        CommitRequest {
            branch: BRANCH.to_owned(),
            edits: self.edits.clone(),
            provenance: Provenance {
                who: self.who.to_owned(),
                why: "simulated".to_owned(),
                approved_by: None,
            },
            once: Some(self.once.clone()),
        }
    }
}

struct Run {
    rng: Rng,
    store: Store<SimStorage, SimClock>,
    model: Model,
    /// Every write answered, with the commit it was answered with.
    answered: Vec<(Write, CommitId)>,
    next_once: usize,
    outcome: Outcome,
}

pub fn run(seed: u64) -> Result<Outcome, String> {
    let mut rng = Rng::new(seed);
    let clock = SimClock::new(&mut rng);
    let mut store = Store::open(SimStorage::default(), clock)
        .map_err(|e| format!("empty store fails to open: {e}"))?;
    store
        .create_branch(BRANCH, MAIN_BRANCH)
        .map_err(|e| format!("the branch cannot be made: {e}"))?;
    let mut run = Run {
        rng,
        store,
        model: Model::new(),
        answered: Vec::new(),
        next_once: 0,
        outcome: Outcome::default(),
    };
    for step in 0..STEPS {
        run.step(step)?;
        run.check(step)?;
    }
    Ok(run.outcome)
}

impl Run {
    fn step(&mut self, step: usize) -> Result<(), String> {
        let roll = self.rng.below(100);
        if roll < NEW_PERCENT {
            self.write(step)
        } else if roll < NEW_PERCENT + RESEND_PERCENT {
            self.resend(step)
        } else if roll < NEW_PERCENT + RESEND_PERCENT + REUSE_PERCENT {
            self.reuse(step)
        } else {
            let power = self.rng.percent(50);
            self.restart(step, power, None)
        }
    }

    fn write(&mut self, step: usize) -> Result<(), String> {
        // The writers take turns and count alike, so each `once` is
        // used by both, as writers that never meet would.
        let who = WRITERS[self.next_once % WRITERS.len()];
        let once = format!("w-{}", self.next_once / WRITERS.len());
        self.next_once += 1;
        let write = Write {
            who,
            once,
            edits: self.random_edits(),
        };
        let fault = self.rng.percent(SYNC_FAULT_PERCENT).then(|| {
            if self.rng.percent(50) {
                SyncFault::KeepPending
            } else {
                SyncFault::DropPending
            }
        });
        if let Some(fault) = fault {
            self.store.storage_mut().fault_next_sync(fault);
        }
        match (self.store.commit_request(write.request(), None), fault) {
            (Ok(id), None) => {
                self.answer(step, write, id);
                self.outcome.writes += 1;
                Ok(())
            }
            (Err(StoreError::Log(LogError::Io(_))), Some(fault)) => {
                self.trace(step, format!("sync fault {fault:?} under {}", write.once));
                let power = fault == SyncFault::DropPending || self.rng.percent(50);
                self.restart(step, power, Some(write))
            }
            (result, fault) => Err(format!(
                "step {step}: a write with fault {fault:?} returned {result:?}"
            )),
        }
    }

    /// Notes a write answered for the first time.
    fn answer(&mut self, step: usize, write: Write, id: CommitId) {
        for edit in &write.edits {
            match &edit.value {
                Some(value) => self.model.insert(edit.key.clone(), value.clone()),
                None => self.model.remove(&edit.key),
            };
        }
        self.trace(step, format!("{} wrote {}", write.who, write.once));
        self.answered.push((write, id));
    }

    fn resend(&mut self, step: usize) -> Result<(), String> {
        let Some((write, id)) = self.pick() else {
            return Ok(());
        };
        let answers = if self.rng.percent(TWICE_IN_A_GROUP_PERCENT) {
            self.store
                .commit_all(vec![write.request(), write.request()])
                .map_err(|e| format!("step {step}: a group sent again fails: {e}"))?
        } else {
            vec![self.store.commit_request(write.request(), None)]
        };
        for answer in answers {
            match answer {
                Ok(again) if again == id => {}
                other => {
                    return Err(format!(
                        "step {step}: {} sent again was answered {other:?}, not its commit",
                        write.once
                    ));
                }
            }
        }
        self.outcome.resends += 1;
        Ok(())
    }

    fn reuse(&mut self, step: usize) -> Result<(), String> {
        let Some((write, _)) = self.pick() else {
            return Ok(());
        };
        let other = Write {
            edits: self.random_edits(),
            ..write.clone()
        };
        if other.edits == write.edits {
            return Ok(());
        }
        match self.store.commit_request(other.request(), None) {
            Err(StoreError::OnceReused) => {
                self.outcome.refused_reuses += 1;
                Ok(())
            }
            other => Err(format!(
                "step {step}: another write under {} was answered {other:?}",
                write.once
            )),
        }
    }

    fn pick(&mut self) -> Option<(Write, CommitId)> {
        if self.answered.is_empty() {
            return None;
        }
        let at = self.rng.below(self.answered.len() as u64) as usize;
        Some(self.answered[at].clone())
    }

    /// Restarts the store, then sends again the write whose answer never
    /// came, if there is one: what its writer would do.
    fn restart(
        &mut self,
        step: usize,
        power: bool,
        unanswered: Option<Write>,
    ) -> Result<(), String> {
        let disk = if power {
            self.store.storage_mut().power_cut(&mut self.rng)
        } else {
            self.store.storage_mut().process_crash()
        };
        let clock = SimClock::new(&mut self.rng);
        self.store = Store::open(disk, clock)
            .map_err(|e| format!("step {step}: store fails to reopen: {e}"))?;
        self.outcome.restarts += 1;
        let Some(write) = unanswered else {
            return Ok(());
        };
        let was_kept = self.store.written_once(write.who, &write.once);
        let id = self
            .store
            .commit_request(write.request(), None)
            .map_err(|e| format!("step {step}: the write sent again fails: {e}"))?;
        match was_kept {
            Some(kept) if kept != id => {
                return Err(format!(
                    "step {step}: {} was on the disk as one commit and answered as another",
                    write.once
                ));
            }
            Some(_) => self.outcome.in_flight_kept += 1,
            None => self.outcome.in_flight_lost += 1,
        }
        self.outcome.writes += 1;
        self.answer(step, write, id);
        Ok(())
    }

    /// One commit per write answered, each found by its `once`, and the
    /// branch holding what they wrote.
    fn check(&self, step: usize) -> Result<(), String> {
        let commits = self.store.log(BRANCH).len();
        if commits != self.answered.len() {
            return Err(format!(
                "step {step}: the branch holds {commits} commits for {} writes",
                self.answered.len()
            ));
        }
        for (write, id) in &self.answered {
            if self.store.written_once(write.who, &write.once) != Some(*id) {
                return Err(format!(
                    "step {step}: {} of {} no longer names its commit",
                    write.once, write.who
                ));
            }
        }
        let held: Model = self
            .store
            .entries(BRANCH)
            .into_iter()
            .map(|(key, value)| (key.to_vec(), value.to_vec()))
            .collect();
        if held != self.model {
            return Err(format!(
                "step {step}: the branch does not hold what the writes made it"
            ));
        }
        Ok(())
    }

    fn random_edits(&mut self) -> Vec<Edit> {
        let count = 1 + self.rng.below(MAX_EDITS);
        (0..count)
            .map(|_| {
                let key = format!("k{:02}", self.rng.below(KEY_SPACE)).into_bytes();
                let value = (!self.rng.percent(REMOVE_PERCENT))
                    .then(|| self.rng.next_u64().to_le_bytes().to_vec());
                Edit { key, value }
            })
            .collect()
    }

    fn trace(&mut self, step: usize, event: String) {
        self.outcome.trace.push(format!("{step}: {event}"));
    }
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
                     --lib sim::once_run::tests::replay_seed -- --ignored --exact --nocapture"
                )
            });
            total.writes += outcome.writes;
            total.resends += outcome.resends;
            total.refused_reuses += outcome.refused_reuses;
            total.restarts += outcome.restarts;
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

        assert!(total.writes >= 5_000, "{total:?}");
        assert!(total.resends >= 2_000, "{total:?}");
        assert!(total.refused_reuses >= 500, "{total:?}");
        assert!(total.restarts >= 1_000, "{total:?}");
        assert!(total.in_flight_kept >= 100, "{total:?}");
        assert!(total.in_flight_lost >= 100, "{total:?}");
    }

    #[test]
    #[ignore = "10,000 seeds; run with --ignored"]
    fn ten_thousand_seeds_once() {
        let seeds = std::env::var(SEEDS_ENV)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(FULL_SEEDS);
        let total = run_seeds(seeds);
        println!(
            "once, {seeds} seeds: {} writes, {} sent again, {} other writes under a used once \
             refused, {} restarts; of the writes whose sync failed, {} were on the disk when \
             sent again and {} were written then",
            total.writes,
            total.resends,
            total.refused_reuses,
            total.restarts,
            total.in_flight_kept,
            total.in_flight_lost
        );
    }

    #[test]
    #[ignore = "replays UMBRACHYX_SEED"]
    fn replay_seed() {
        let Some(seed) = std::env::var("UMBRACHYX_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
        else {
            return;
        };
        match run(seed) {
            Ok(outcome) => println!("{}", outcome.trace.join("\n")),
            Err(error) => panic!("seed {seed}: {error}"),
        }
    }
}
