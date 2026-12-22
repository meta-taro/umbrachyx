//! One simulated run of the store: commits of several edits to several
//! branches, new branches, failed syncs, process crashes and power cuts, and
//! a clock that sometimes goes backwards, all chosen by a seed.
//!
//! The promises, checked after every restart:
//! - every branch exists and holds exactly what the acknowledged commits
//!   wrote to it, and branches see nothing of each other's later commits;
//! - a commit whose sync was interrupted is there whole or not at all, and
//!   so is a group of commits written with one sync;
//! - recorded times never go backwards, across commits and restarts;
//! - a change approved into `main` stays there, and a change rejected
//!   stays rejected and off the list of changes waiting.
//!
//! A second store follows the first as a replica would: now and then it
//! asks for what comes after the records it holds, a few bytes at a time,
//! over a network that loses answers, delivers old ones, cuts them short
//! and flips bits in them, and it crashes and loses power on its own. Checked at every ask, also
//! right after a sync failed on the first store and after its restarts:
//! - the replica never holds a record the first store does not, so a
//!   record is only ever handed out once it is synced;
//! - once it has everything, it holds the same branches, heads, values
//!   and decisions.
//!
//! Half the keys are in a table held by the latest-value engine, so every
//! promise above holds for it too; undoing a commit must leave that table
//! as it was.
//!
//! In half the runs the cells commits write wait beside the trees and
//! enter them at moments the seed picks, handed over and taken in as a
//! server's thread for it would, or all at once; a tree made for a store
//! that has restarted since comes back to the new one, which must leave
//! it. After every step each branch must read as its model, key by key
//! and as a whole, whatever waits.
//!
//! Damage to the disk is the log's business and is covered by its own run.

use std::collections::BTreeMap;

use super::disk::{SimStorage, SyncFault};
use super::net::{Carried, Link, Net};
use super::rng::Rng;
use crate::log::{Edit, Engine, LogError};
use crate::store::follow::{FollowError, follow_once};
use crate::store::{
    Approved, Clock, CommitId, CommitRequest, Entering, MAIN_BRANCH, Merged, Provenance, Reverted,
    Store, StoreError,
};

const STEPS: usize = 64;
/// Out of 100, per step; the rest cut power.
const COMMIT_PERCENT: u64 = 80;
const PROCESS_CRASH_PERCENT: u64 = 10;
/// Out of 100, per commit.
const SYNC_FAULT_PERCENT: u64 = 6;
/// Small, so commits keep overwriting and removing each other's keys.
const KEY_SPACE: u64 = 200;
const MAX_EDITS: u64 = 6;
/// Out of 100, per edit.
const REMOVE_PERCENT: u64 = 20;
/// Out of 100, per edit: a key in the latest-value table.
const LATEST_PERCENT: u64 = 50;
const LATEST_TABLE: &str = "pos";
/// Out of 100, per commit step: make a branch, merge two branches, or undo
/// a branch's latest commit instead.
const NEW_BRANCH_PERCENT: u64 = 8;
const MERGE_PERCENT: u64 = 8;
const REVERT_PERCENT: u64 = 4;
/// Out of 100, per commit step: approve or reject a change waiting. Drawn
/// from its own generator, so adding reviews left the other choices of a
/// seed as they were.
const REVIEW_PERCENT: u64 = 6;
/// Mixed into the seed for the generator that picks when cells enter the
/// trees: its own, so the other choices of a seed are as they were.
const CELLS_SALT: u64 = 0x5eed_ce11_5a17_2026;
/// The most cells that may wait beside a tree in a run that lets any.
const MAX_CELLS_WAITING: u64 = 40;
/// Out of 100, per step of such a run: hand the waiting cells over; make
/// the tree of the ones handed over and take it in; put every cell in.
const HAND_OVER_PERCENT: u64 = 35;
const TAKE_IN_PERCENT: u64 = 25;
const SETTLE_PERCENT: u64 = 8;
/// Mixed into the seed for the review generator.
const REVIEW_SALT: u64 = 0x5eed_a991_2026_1111;
/// Out of 100, per plain commit step: write several commits with one sync.
const GROUP_PERCENT: u64 = 25;
const MAX_GROUP: u64 = 5;
/// Out of 100, per reading of the clock.
/// How often, after a step, the replica asks for more, and the most bytes
/// it asks for: small, so records arrive a few at a time.
const REPLICA_PULL_PERCENT: u64 = 60;
const MAX_PULL_BYTES: u64 = 512;
/// How often, after a step, the replica crashes or loses power.
const REPLICA_RESTART_PERCENT: u64 = 10;
/// The replica's choices are drawn apart, as reviews are.
const REPLICA_SALT: u64 = 0x5eed_4e91_1ca0_2026;
const CLOCK_BACK_PERCENT: u64 = 5;
const START_MICROS: u64 = 1_800_000_000_000_000;

type Model = BTreeMap<Vec<u8>, Vec<u8>>;
/// What each branch should hold.
type Models = BTreeMap<String, Model>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub trace: Vec<String>,
    pub commits: usize,
    /// Groups of commits written with one sync, also counted in `commits`.
    pub groups: usize,
    pub restarts: usize,
    /// Interrupted commits that came back whole, and that did not.
    pub in_flight_kept: usize,
    pub in_flight_lost: usize,
    pub clock_went_back: usize,
    pub branches_made: usize,
    pub merges: usize,
    pub merge_conflicts: usize,
    pub reverts: usize,
    pub approvals: usize,
    pub approvals_refused_for_conflicts: usize,
    pub rejections: usize,
    /// Times the replica was sent records, how many it ended with over
    /// all runs, and its own restarts.
    pub replica_pulls: usize,
    pub replica_records: usize,
    pub replica_restarts: usize,
    /// Runs in which the replica held current values only.
    pub replicas_holding_current_only: usize,
    /// Times cells were handed over to enter a tree; trees made of them
    /// that the store took in, and that it left because the cells had
    /// entered another way or the store had restarted.
    pub cells_handed_over: usize,
    pub trees_taken_in: usize,
    pub trees_left: usize,
    /// What the network did to the answers on their way to the replica.
    pub carried: Carried,
}

/// A clock a seed controls. It mostly moves forward a little, and sometimes
/// jumps back, as a wall clock corrected by NTP can.
pub struct SimClock {
    rng: Rng,
    now: u64,
    went_back: usize,
}

impl SimClock {
    pub(super) fn new(rng: &mut Rng) -> Self {
        Self {
            rng: Rng::new(rng.next_u64()),
            now: START_MICROS,
            went_back: 0,
        }
    }
}

impl Clock for SimClock {
    fn now_micros(&mut self) -> u64 {
        if self.rng.percent(CLOCK_BACK_PERCENT) {
            self.now = self.now.saturating_sub(self.rng.below(1_000_000));
            self.went_back += 1;
        } else {
            self.now += self.rng.below(2_000);
        }
        self.now
    }
}

struct Run {
    rng: Rng,
    store: Store<SimStorage, SimClock>,
    models: Models,
    /// The branch and edits of each commit whose sync was interrupted, in
    /// order: one commit, or a group.
    in_flight: Option<Vec<(String, Vec<Edit>)>>,
    /// The time of the latest acknowledged commit.
    acknowledged_time: u64,
    outcome: Outcome,
    review: Rng,
    /// Per branch, the head of the last change rejected on it.
    rejected: BTreeMap<String, CommitId>,
    /// A store that follows `store` through its log.
    replica: Store<SimStorage, SimClock>,
    /// Whether the replica holds current values only: no tree and no
    /// record of commits.
    replica_holds_current_only: bool,
    following: Rng,
    net: Net,
    /// Picks when cells enter the trees.
    cells: Rng,
    /// How many cells may wait beside a tree; none in half the runs.
    cells_wait: usize,
    /// Cells handed over and not taken in yet.
    entering: Option<Entering>,
}

pub fn run(seed: u64) -> Result<Outcome, String> {
    let mut rng = Rng::new(seed);
    let clock = SimClock::new(&mut rng);
    let mut store = Store::open(SimStorage::default(), clock)
        .map_err(|e| format!("empty store fails to open: {e}"))?;
    store
        .declare_table(LATEST_TABLE.as_bytes(), Engine::Latest, provenance(0))
        .map_err(|e| format!("declaring the latest-value table fails: {e}"))?;
    let mut following = Rng::new(seed ^ REPLICA_SALT);
    // Every other seed, the replica holds current values only.
    let replica_holds_current_only = seed % 2 == 1;
    let replica = open_replica(
        SimStorage::default(),
        SimClock::new(&mut following),
        replica_holds_current_only,
    )
    .map_err(|e| format!("empty replica fails to open: {e}"))?;
    let mut cells = Rng::new(seed ^ CELLS_SALT);
    let cells_wait = if (seed / 2) % 2 == 1 {
        1 + cells.below(MAX_CELLS_WAITING) as usize
    } else {
        0
    };
    store.let_cells_wait(cells_wait);
    let mut run = Run {
        rng,
        store,
        models: Models::from([(MAIN_BRANCH.to_owned(), Model::new())]),
        in_flight: None,
        acknowledged_time: 0,
        outcome: Outcome::default(),
        review: Rng::new(seed ^ REVIEW_SALT),
        rejected: BTreeMap::new(),
        replica,
        replica_holds_current_only,
        following,
        net: Net::default(),
        cells,
        cells_wait,
        entering: None,
    };
    for step in 0..STEPS {
        run.step(step)?;
        run.tend_cells(step)?;
        run.follow(step)?;
    }
    run.check_replica()?;
    run.outcome.clock_went_back += run.store.clock_mut().went_back;
    Ok(run.outcome)
}

impl Run {
    fn step(&mut self, step: usize) -> Result<(), String> {
        let roll = self.rng.below(100);
        if roll < COMMIT_PERCENT {
            self.commit(step)
        } else if roll < COMMIT_PERCENT + PROCESS_CRASH_PERCENT {
            self.restart(step, false)
        } else {
            self.restart(step, true)
        }
    }

    /// Moves cells on their way into the trees, then reads every branch.
    fn tend_cells(&mut self, step: usize) -> Result<(), String> {
        if self.cells_wait == 0 {
            return Ok(());
        }
        let roll = self.cells.below(100);
        if roll < HAND_OVER_PERCENT {
            if self.entering.is_none() {
                self.entering = self.store.hand_cells_over();
                self.outcome.cells_handed_over += usize::from(self.entering.is_some());
            }
        } else if roll < HAND_OVER_PERCENT + TAKE_IN_PERCENT {
            if let Some(entering) = self.entering.take() {
                let was_entering = self.store.has_cells_entering();
                drop(self.store.take_in_entered(entering.enter()));
                if was_entering && !self.store.has_cells_entering() {
                    self.outcome.trees_taken_in += 1;
                } else {
                    self.outcome.trees_left += 1;
                }
            }
        } else if roll < HAND_OVER_PERCENT + TAKE_IN_PERCENT + SETTLE_PERCENT {
            self.store.settle();
        }
        self.check_reads(step)
    }

    /// Every branch holds its model, read as a whole and key by key.
    fn check_reads(&self, step: usize) -> Result<(), String> {
        for (branch, model) in &self.models {
            if entries_of(&self.store, branch) != *model {
                return Err(format!(
                    "step {step}: {branch} does not read as what was written to it"
                ));
            }
            for (key, value) in model {
                if self.store.get(branch, key).as_deref() != Some(value.as_slice()) {
                    return Err(format!(
                        "step {step}: {branch} reads a key apart from the whole"
                    ));
                }
            }
        }
        Ok(())
    }

    fn commit(&mut self, step: usize) -> Result<(), String> {
        if self.review.percent(REVIEW_PERCENT) {
            return self.review(step);
        }
        if self.rng.percent(NEW_BRANCH_PERCENT) {
            return self.new_branch(step);
        }
        if self.rng.percent(MERGE_PERCENT) {
            return self.merge(step);
        }
        if self.rng.percent(REVERT_PERCENT) {
            return self.revert_latest(step);
        }
        let count = if self.rng.percent(GROUP_PERCENT) {
            2 + self.rng.below(MAX_GROUP - 1)
        } else {
            1
        };
        let commits: Vec<(String, Vec<Edit>)> = (0..count)
            .map(|_| (self.random_branch(), self.random_edits()))
            .collect();
        let fault = if self.rng.percent(SYNC_FAULT_PERCENT) {
            Some(if self.rng.percent(50) {
                SyncFault::KeepPending
            } else {
                SyncFault::DropPending
            })
        } else {
            None
        };
        if let Some(fault) = fault {
            self.store.storage_mut().fault_next_sync(fault);
        }
        match (self.write(step, &commits), fault) {
            (Ok(()), None) => {
                for (branch, edits) in &commits {
                    apply(self.models.get_mut(branch).expect("known branch"), edits);
                    self.trace(step, format!("commit {} edits to {branch}", edits.len()));
                }
                self.outcome.commits += commits.len();
                self.outcome.groups += usize::from(commits.len() > 1);
                self.check_time(step)?;
                self.acknowledged_time = self.store.last_time();
                Ok(())
            }
            (Err(StoreError::Log(LogError::Io(_))), Some(fault)) => {
                if fault == SyncFault::KeepPending {
                    self.in_flight = Some(commits);
                }
                self.trace(step, format!("sync fault {fault:?}"));
                // A replica asking now must not be handed the record
                // whose sync just failed.
                self.pull(step, usize::MAX)?;
                let power = fault == SyncFault::DropPending || self.rng.percent(50);
                self.restart(step, power)
            }
            (result, fault) => Err(format!(
                "step {step}: commit with fault {fault:?} returned {result:?}"
            )),
        }
    }

    /// One commit through `commit`, several through `commit_all`.
    fn write(&mut self, step: usize, commits: &[(String, Vec<Edit>)]) -> Result<(), StoreError> {
        if let [(branch, edits)] = commits {
            return self
                .store
                .commit(branch, edits.clone(), provenance(step))
                .map(drop);
        }
        let requests = commits
            .iter()
            .map(|(branch, edits)| CommitRequest {
                branch: branch.clone(),
                edits: edits.clone(),
                provenance: provenance(step),
                once: None,
            })
            .collect();
        for result in self.store.commit_all(requests)? {
            result?;
        }
        Ok(())
    }

    fn new_branch(&mut self, step: usize) -> Result<(), String> {
        let name = format!("b{}", self.models.len());
        let from = self.random_branch();
        self.store
            .create_branch(&name, &from)
            .map_err(|e| format!("step {step}: branch {name} from {from}: {e}"))?;
        let model = self.models[&from].clone();
        self.models.insert(name.clone(), model);
        self.outcome.branches_made += 1;
        self.trace(step, format!("branch {name} from {from}"));
        Ok(())
    }

    /// Merge semantics are tested on their own; here the point is that what
    /// a merge wrote comes back after a restart. So the store's own result
    /// becomes what the branch should hold.
    fn merge(&mut self, step: usize) -> Result<(), String> {
        let into = self.random_branch();
        let from = self.random_branch();
        let merged = self
            .store
            .merge(&into, &from, provenance(step))
            .map_err(|e| format!("step {step}: merge {from} into {into}: {e}"))?;
        match merged {
            Merged::Commit(_) => self.outcome.merges += 1,
            Merged::Conflicts(_) => self.outcome.merge_conflicts += 1,
            Merged::UpToDate => {}
        }
        self.models
            .insert(into.clone(), entries_of(&self.store, &into));
        self.trace(step, format!("merge {from} into {into}: {merged:?}"));
        Ok(())
    }

    /// Approves or rejects one change waiting. An approval that merges
    /// becomes what `main` should hold; one that conflicts writes nothing;
    /// a rejection takes the change off the list.
    fn review(&mut self, step: usize) -> Result<(), String> {
        let pending = self
            .store
            .pending()
            .map_err(|e| format!("step {step}: listing changes waiting: {e}"))?;
        if pending.is_empty() {
            return Ok(());
        }
        let change = &pending[self.review.below(pending.len() as u64) as usize];
        let (branch, head) = (change.branch.clone(), change.head);
        if self.review.percent(50) {
            let main_before = self.store.head(MAIN_BRANCH);
            let approved = self
                .store
                .approve(&branch, &head, provenance(step))
                .map_err(|e| format!("step {step}: approving {branch}: {e}"))?;
            match approved {
                Approved::Commit(_) => {
                    self.outcome.approvals += 1;
                    self.models
                        .insert(MAIN_BRANCH.to_owned(), entries_of(&self.store, MAIN_BRANCH));
                }
                Approved::Conflicts(_) if self.store.head(MAIN_BRANCH) == main_before => {
                    self.outcome.approvals_refused_for_conflicts += 1;
                }
                Approved::Conflicts(_) => {
                    return Err(format!("step {step}: a refused approval moved main"));
                }
            }
            self.trace(step, format!("approve {branch}"));
        } else {
            self.store
                .reject(&branch, &head, provenance(step))
                .map_err(|e| format!("step {step}: rejecting {branch}: {e}"))?;
            self.rejected.insert(branch.clone(), head);
            self.outcome.rejections += 1;
            self.trace(step, format!("reject {branch}"));
        }
        self.check_rejections(step)
    }

    /// Each branch's last rejection is as recorded, and a branch still at
    /// the head it was rejected at is not waiting.
    fn check_rejections(&self, step: usize) -> Result<(), String> {
        let waiting: Vec<String> = self
            .store
            .pending()
            .map_err(|e| format!("step {step}: listing changes waiting: {e}"))?
            .into_iter()
            .map(|change| change.branch)
            .collect();
        for (branch, head) in &self.rejected {
            if self.store.rejection(branch).map(|r| r.head) != Some(*head) {
                return Err(format!(
                    "step {step}: the rejection of {branch} was not kept"
                ));
            }
            if self.store.head(branch) == Some(*head) && waiting.contains(branch) {
                return Err(format!("step {step}: rejected {branch} is waiting again"));
            }
        }
        Ok(())
    }

    /// Undoing a branch's latest commit cannot conflict, and must give back
    /// what the branch held before it in the tables that keep history,
    /// leaving the latest-value table as it is.
    fn revert_latest(&mut self, step: usize) -> Result<(), String> {
        let branch = self.random_branch();
        let Some(head) = self.store.head(&branch) else {
            return Ok(());
        };
        let before = self
            .store
            .commit_info(&head)
            .and_then(|info| info.parent)
            .map(|parent| self.store.entries_at(&parent))
            .unwrap_or_default();
        let latest_now: Model = entries_of(&self.store, &branch)
            .into_iter()
            .filter(|(key, _)| is_latest(key))
            .collect();
        let reverted = self
            .store
            .revert(&branch, &head, provenance(step))
            .map_err(|e| format!("step {step}: revert on {branch}: {e}"))?;
        if !matches!(reverted, Reverted::Commit(_)) {
            return Err(format!(
                "step {step}: undoing the latest commit on {branch} gave {reverted:?}"
            ));
        }
        let held = entries_of(&self.store, &branch);
        let expected: Model = before
            .into_iter()
            .map(|(k, v)| (k.to_vec(), v.to_vec()))
            .filter(|(key, _)| !is_latest(key))
            .chain(latest_now)
            .collect();
        if held != expected {
            return Err(format!(
                "step {step}: undoing the latest commit on {branch} did not restore it"
            ));
        }
        self.models.insert(branch.clone(), held);
        self.outcome.reverts += 1;
        self.trace(step, format!("revert latest on {branch}"));
        Ok(())
    }

    /// What the replica does after a step: sometimes it restarts,
    /// sometimes it asks for more.
    fn follow(&mut self, step: usize) -> Result<(), String> {
        if self.following.percent(REPLICA_RESTART_PERCENT) {
            let disk = if self.following.percent(50) {
                self.replica.storage_mut().power_cut(&mut self.following)
            } else {
                self.replica.storage_mut().process_crash()
            };
            let clock = SimClock::new(&mut self.following);
            self.replica = open_replica(disk, clock, self.replica_holds_current_only)
                .map_err(|e| format!("step {step}: replica fails to reopen: {e}"))?;
            self.outcome.replica_restarts += 1;
        }
        if self.following.percent(REPLICA_PULL_PERCENT) {
            let max_bytes = 1 + self.following.below(MAX_PULL_BYTES) as usize;
            self.pull(step, max_bytes)?;
        }
        Ok(())
    }

    /// The replica asks, over the network, for what comes after the
    /// records it holds. Whatever arrives, the first store must hold the
    /// records the replica holds, with the same chain: it refuses to
    /// answer otherwise, and a refusal fails the run.
    fn pull(&mut self, step: usize, max_bytes: usize) -> Result<(), String> {
        let before = self.replica.log_records();
        let mut link = Link {
            store: &mut self.store,
            net: &mut self.net,
            rng: &mut self.following,
        };
        match follow_once(&mut link, &mut self.replica, max_bytes) {
            Ok(progress) => self.outcome.replica_pulls += usize::from(progress.held > before),
            Err(FollowError::Link(_)) => {}
            // Bytes that do not check out are refused whole.
            Err(FollowError::Store(StoreError::Log(_))) if self.net.last_was_flipped => {
                if self.replica.log_records() != before {
                    return Err(format!(
                        "step {step}: the replica kept records out of damaged bytes"
                    ));
                }
            }
            Err(error) => {
                return Err(format!(
                    "step {step}: the replica, with {before} records, cannot follow the store, \
                     with {}: {error}",
                    self.store.log_records()
                ));
            }
        }
        Ok(())
    }

    /// Once it has every record, the replica holds what the store holds.
    fn check_replica(&mut self) -> Result<(), String> {
        // The network mends: what was on its way is gone, and every
        // answer from here on arrives as sent.
        loop {
            let progress = follow_once(&mut self.store, &mut self.replica, usize::MAX)
                .map_err(|e| format!("the replica cannot follow the store to its end: {e}"))?;
            if progress.is_caught_up() {
                break;
            }
        }
        self.outcome.carried = self.net.carried;
        self.check_replica_reads()?;
        if !self.replica_holds_current_only {
            if self.replica.decisions(usize::MAX) != self.store.decisions(usize::MAX) {
                return Err("the replica has other decisions".to_owned());
            }
            self.outcome.replica_records += self.replica.log_records() as usize;
            return Ok(());
        }
        // It kept no past, and its log kept all of it: opened as any
        // store, the same disk holds what the first store holds.
        self.outcome.replicas_holding_current_only += 1;
        let disk = self.replica.storage_mut().process_crash();
        self.replica = Store::open(disk, SimClock::new(&mut self.following))
            .map_err(|e| format!("the replica fails to open as a store with history: {e}"))?;
        self.check_replica_reads()?;
        if self.replica.decisions(usize::MAX) != self.store.decisions(usize::MAX) {
            return Err("opened with history, the replica has other decisions".to_owned());
        }
        for branch in self.store.branches() {
            for key in self.store.entries(branch).iter().map(|(key, _)| key) {
                if self.replica.history(branch, key) != self.store.history(branch, key) {
                    return Err(format!(
                        "opened with history, the replica has another history on {branch}"
                    ));
                }
            }
        }
        self.outcome.replica_records += self.replica.log_records() as usize;
        Ok(())
    }

    /// The replica has the first store's branches, each at the same
    /// commit with the same values.
    fn check_replica_reads(&self) -> Result<(), String> {
        let branches: Vec<String> = self.store.branches().map(str::to_owned).collect();
        if !self
            .replica
            .branches()
            .eq(branches.iter().map(String::as_str))
        {
            return Err("the replica has other branches".to_owned());
        }
        for branch in &branches {
            if self.replica.head(branch) != self.store.head(branch) {
                return Err(format!("the replica's {branch} is at another commit"));
            }
            if entries_of(&self.replica, branch) != entries_of(&self.store, branch) {
                return Err(format!("the replica's {branch} holds other values"));
            }
            // And asked for one key at a time, which is another way in.
            for (key, value) in self.store.entries(branch) {
                if self.replica.get(branch, &key) != Some(value) {
                    return Err(format!(
                        "the replica's {branch} reads another value for a key"
                    ));
                }
            }
        }
        Ok(())
    }

    fn random_branch(&mut self) -> String {
        let index = self.rng.below(self.models.len() as u64) as usize;
        self.models.keys().nth(index).expect("in range").clone()
    }

    fn restart(&mut self, step: usize, power: bool) -> Result<(), String> {
        let disk = if power {
            self.store.storage_mut().power_cut(&mut self.rng)
        } else {
            self.store.storage_mut().process_crash()
        };
        self.outcome.restarts += 1;
        // The clock is replaced on restart; count what the old one did.
        self.outcome.clock_went_back += self.store.clock_mut().went_back;
        let clock = SimClock::new(&mut self.rng);
        self.store = Store::open(disk, clock)
            .map_err(|e| format!("step {step}: store fails to reopen: {e}"))?;
        // Cells handed over before are not this store's: the tree made
        // of them is brought to it all the same, and must be left.
        self.store.let_cells_wait(self.cells_wait);
        self.check_recovered(step)?;
        self.check_time(step)?;
        self.check_rejections(step)?;
        self.acknowledged_time = self.store.last_time();
        Ok(())
    }

    fn check_recovered(&mut self, step: usize) -> Result<(), String> {
        let branches: Vec<&str> = self.store.branches().collect();
        if !branches
            .iter()
            .copied()
            .eq(self.models.keys().map(String::as_str))
        {
            return Err(format!(
                "step {step}: branches {branches:?} came back, expected {:?}",
                self.models.keys().collect::<Vec<_>>()
            ));
        }
        let held: Models = self
            .models
            .keys()
            .map(|branch| (branch.clone(), entries_of(&self.store, branch)))
            .collect();
        if held == self.models {
            if self.in_flight.take().is_some() {
                self.outcome.in_flight_lost += 1;
            }
        } else {
            let Some(in_flight) = self.in_flight.take() else {
                return Err(format!(
                    "step {step}: branches do not hold what acknowledged commits wrote"
                ));
            };
            let mut with_in_flight = self.models.clone();
            for (branch, edits) in &in_flight {
                apply(with_in_flight.get_mut(branch).expect("known branch"), edits);
            }
            if held != with_in_flight {
                return Err(format!(
                    "step {step}: branches hold neither the acknowledged state nor that \
                     state with every interrupted commit"
                ));
            }
            self.models = with_in_flight;
            self.outcome.in_flight_kept += 1;
        }
        let head = self.store.head(MAIN_BRANCH).map(|id| hex(&id));
        self.trace(step, format!("reopened, main at {head:?}"));
        Ok(())
    }

    fn check_time(&self, step: usize) -> Result<(), String> {
        if self.store.last_time() < self.acknowledged_time {
            return Err(format!(
                "step {step}: recorded time went back from {} to {}",
                self.acknowledged_time,
                self.store.last_time()
            ));
        }
        Ok(())
    }

    fn random_edits(&mut self) -> Vec<Edit> {
        let count = 1 + self.rng.below(MAX_EDITS);
        (0..count)
            .map(|_| {
                let number = self.rng.below(KEY_SPACE);
                let key = if self.rng.percent(LATEST_PERCENT) {
                    format!("{LATEST_TABLE}/{number:03}")
                } else {
                    format!("k{number:03}")
                }
                .into_bytes();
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

pub(super) fn provenance(step: usize) -> Provenance {
    Provenance {
        who: "agent:sim".to_owned(),
        why: format!("step {step}"),
        approved_by: None,
    }
}

fn apply(model: &mut Model, edits: &[Edit]) {
    for edit in edits {
        match &edit.value {
            Some(value) => model.insert(edit.key.clone(), value.clone()),
            None => model.remove(&edit.key),
        };
    }
}

fn is_latest(key: &[u8]) -> bool {
    key.starts_with(LATEST_TABLE.as_bytes()) && key.get(LATEST_TABLE.len()) == Some(&b'/')
}

fn open_replica(
    disk: SimStorage,
    clock: SimClock,
    holds_current_only: bool,
) -> Result<Store<SimStorage, SimClock>, StoreError> {
    if holds_current_only {
        Store::open_current_values(disk, None, clock)
    } else {
        Store::open(disk, clock)
    }
}

fn entries_of(store: &Store<SimStorage, SimClock>, branch: &str) -> Model {
    store
        .entries(branch)
        .into_iter()
        .map(|(k, v)| (k.to_vec(), v.to_vec()))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().take(8).map(|b| format!("{b:02x}")).collect()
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
                     --lib sim::store_run::tests::replay_seed -- --ignored --exact --nocapture"
                )
            });
            total.commits += outcome.commits;
            total.groups += outcome.groups;
            total.restarts += outcome.restarts;
            total.in_flight_kept += outcome.in_flight_kept;
            total.in_flight_lost += outcome.in_flight_lost;
            total.clock_went_back += outcome.clock_went_back;
            total.branches_made += outcome.branches_made;
            total.merges += outcome.merges;
            total.merge_conflicts += outcome.merge_conflicts;
            total.reverts += outcome.reverts;
            total.approvals += outcome.approvals;
            total.approvals_refused_for_conflicts += outcome.approvals_refused_for_conflicts;
            total.rejections += outcome.rejections;
            total.replica_pulls += outcome.replica_pulls;
            total.replica_records += outcome.replica_records;
            total.replica_restarts += outcome.replica_restarts;
            total.replicas_holding_current_only += outcome.replicas_holding_current_only;
            total.cells_handed_over += outcome.cells_handed_over;
            total.trees_taken_in += outcome.trees_taken_in;
            total.trees_left += outcome.trees_left;
            total.carried.lost += outcome.carried.lost;
            total.carried.late += outcome.carried.late;
            total.carried.cut += outcome.carried.cut;
            total.carried.flipped += outcome.carried.flipped;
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

        assert!(total.restarts >= 1_000, "{total:?}");
        assert!(total.groups >= 500, "{total:?}");
        assert!(total.in_flight_kept >= 20, "{total:?}");
        assert!(total.in_flight_lost >= 20, "{total:?}");
        assert!(total.clock_went_back >= 100, "{total:?}");
        assert!(total.branches_made >= 500, "{total:?}");
        assert!(total.merges >= 100, "{total:?}");
        assert!(total.merge_conflicts >= 50, "{total:?}");
        assert!(total.reverts >= 100, "{total:?}");
        assert!(total.approvals >= 50, "{total:?}");
        assert!(total.approvals_refused_for_conflicts >= 10, "{total:?}");
        assert!(total.rejections >= 50, "{total:?}");
        assert!(total.replica_pulls >= 5_000, "{total:?}");
        assert!(total.replica_restarts >= 1_000, "{total:?}");
        assert!(total.replicas_holding_current_only >= 100, "{total:?}");
        assert!(total.replica_records >= 10_000, "{total:?}");
        assert!(total.cells_handed_over >= 500, "{total:?}");
        assert!(total.trees_taken_in >= 200, "{total:?}");
        assert!(total.trees_left >= 50, "{total:?}");
        assert!(total.carried.lost >= 500, "{total:?}");
        assert!(total.carried.late >= 200, "{total:?}");
        assert!(total.carried.cut >= 500, "{total:?}");
        assert!(total.carried.flipped >= 100, "{total:?}");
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
            "store, {seeds} seeds: {} commits ({} groups), {} restarts, interrupted commits kept {} \
             and lost {}, clock went back {} times, {} branches made, {} merges, \
             {} merges refused for conflicts, {} reverts, {} approvals ({} refused for \
             conflicts), {} rejections; a replica was sent records {} times, restarted {} \
             times and ended with all {} records; of the answers on their way to it {} were lost, \
             {} arrived late in place of another, {} were cut short and {} had a bit flipped",
            total.commits,
            total.groups,
            total.restarts,
            total.in_flight_kept,
            total.in_flight_lost,
            total.clock_went_back,
            total.branches_made,
            total.merges,
            total.merge_conflicts,
            total.reverts,
            total.approvals,
            total.approvals_refused_for_conflicts,
            total.rejections,
            total.replica_pulls,
            total.replica_restarts,
            total.replica_records,
            total.carried.lost,
            total.carried.late,
            total.carried.cut,
            total.carried.flipped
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
