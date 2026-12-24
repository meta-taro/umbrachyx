//! Group commit without a thread of its own: whoever waits for a commit
//! writes it, together with every commit queued by then, with one sync.
//!
//! A sync costs the same for one commit as for many, so writers that would
//! each wait for their own sync share one instead. Commits are queued in the
//! order sent. A writer that waits and finds nobody writing takes the queue
//! and writes it, its own commit and everyone else's; the others sleep until
//! theirs is answered, and the commits that arrive during that sync are the
//! next writer's group. A lone writer therefore writes its own commit on its
//! own thread: handing it to another thread and being woken with the answer
//! cost two wake-ups, more than the store's own work around the sync. Each
//! writer is still answered only once its commit is durable.
//!
//! Readers on other threads read a [`View`] published after each group,
//! before the group's writers are answered, so a write is seen by every
//! reader by the time its writer hears it is durable.
//!
//! Questions about the history, which a view does not hold, and decisions
//! about changes waiting take the same turn as a writer and write the queue
//! first, so each sees every commit sent before it.
//!
//! A commit sent and never waited for is written by the next writer, the
//! next question, or the stop.
//!
//! One thread is kept, and not for writing: it puts the cells commits
//! wrote into the trees, many at a time, while the writers go on (see
//! `tree`). A decision has every cell put in first; a question reads
//! them where they are.
//!
//! Puts to plain-async tables are the one exception to "answered once
//! durable": a group made only of them is applied and answered without a
//! sync, and the store holds them until the next record it writes, a call
//! to [`Writer::sync_puts`], or the stop. Nothing here keeps time: whoever
//! runs the committer calls `sync_puts` as often as it promises to.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use super::backup::Origin;
use super::follow::{Feed, Follower};
use super::replicas::Replicas;
use super::unsynced::Aside;
use super::{
    Clock, CommitId, CommitRequest, Entered, Entering, Expected, Inspect, NO_COMMIT, Provenance,
    Request, Review, Store, StoreError, View,
};
use crate::log::record::{commit_len, edits_len};
use crate::log::{Edit, LogError, Read, ReadBatch, Storage};

mod copies;
#[cfg(test)]
mod tests;
mod tree;
mod turns;

use tree::{CELLS_THAT_MAY_WAIT, TreeHand};
use turns::{Job, Looked, Slot, Turns, lock};

type Answer = Result<CommitId, StoreError>;

/// Reads the store.
type Question<'a> = Box<dyn FnOnce(&dyn Inspect) + 'a>;
/// Approves or rejects a change.
type Decision<'a> = Box<dyn FnOnce(&mut dyn Review) + 'a>;
/// Reads what a backup needs of the store.
type BackupTurn<'a> = Box<dyn FnOnce(&mut dyn Origin) + 'a>;
/// Reads what a replica is sent.
type FeedTurn<'a> = Box<dyn FnOnce(&mut dyn Feed) + 'a>;
/// Takes in what a primary sent.
type FollowTurn<'a> = Box<dyn FnOnce(&mut dyn Follower) + 'a>;

/// The store behind the turns, with its storage and clock hidden so that
/// writers need not name them.
trait Engine: Send + Sync {
    fn turns(&self) -> &Turns;
    /// Writes a group and answers it. The caller holds the turn.
    fn write(&self, group: Vec<Job>);
    /// Writes everything queued. The caller holds the turn.
    fn write_queue(&self);
    /// As `write_queue`, calling `after_each` once each group written is
    /// answered.
    fn write_queue_then(&self, after_each: &mut dyn FnMut());
    /// See [`Writer::hold_early`].
    fn hold_early(&self, puts: Vec<Edit>, has_writes_out: bool) -> Result<HeldEarly, Vec<Edit>>;
    /// See [`Writer::puts_held_early`].
    fn puts_held_early(&self) -> u64;
    /// Whether the store was there to ask. The caller holds the turn.
    fn inspect(&self, question: Question<'_>) -> bool;
    /// As `inspect`, without writing the queue first and without the
    /// turn: for a question asked while whoever has the turn waits for a
    /// replica.
    fn look(&self, question: Question<'_>) -> bool;
    /// As `inspect`, and publishes the view after it. Refused, the
    /// decision not carried out, if the store was not there or no
    /// replica keeps up; an error after it was carried out if no replica
    /// held it in time.
    fn review(&self, decision: Decision<'_>) -> Result<(), StoreError>;
    /// A replica said it holds this many records, and they checked out.
    fn replica_holds(&self, held: u64);
    /// How many records a replica has said it holds and whether writes
    /// are refused for want of one, if the store waits for replicas.
    fn replicas(&self) -> Option<(u64, bool)>;
    /// As `inspect`, for a backup, without writing the queue first: a
    /// backup holds what was acknowledged, whatever waits. The caller
    /// holds the turn.
    fn back_up(&self, turn: BackupTurn<'_>) -> bool;
    /// As `back_up`, for a replica that asks for records: it is sent
    /// only what was acknowledged. The caller holds the turn.
    fn feed(&self, turn: FeedTurn<'_>) -> bool;
    /// Whether the store follows another, and so takes no writes.
    fn is_following(&self) -> bool;
    /// As `review`, for a store that follows another. The caller holds
    /// the turn.
    fn follow(&self, turn: FollowTurn<'_>) -> bool;
    /// Waits until the log holds more than `after` records, `at_most`
    /// this long, and returns whether it does. Needs no turn.
    fn wait_for_records(&self, after: u64, at_most: Duration) -> bool;
    /// How many records the log held when the last write ended.
    fn records(&self) -> u64;
    /// How many of them it held once its last erasure was written, as
    /// of the last write, or `None` if nothing was erased.
    fn erased_through(&self) -> Option<u64>;
    /// Whether puts were answered that the log does not hold yet, as of
    /// the last group written.
    fn has_unsynced_puts(&self) -> bool;
    /// Writes the queue, then the puts the log does not hold yet. The
    /// caller holds the turn.
    fn sync_puts(&self) -> Result<(), StoreError>;
    /// See [`Writer::should_sync_puts_now`].
    fn should_sync_puts_now(&self) -> bool;
    /// Whether the log refused puts that were already answered.
    fn lost_answered_puts(&self) -> bool;
    /// See [`Writer::note_read`].
    fn note_read(&self, read: &Read<'_>) -> Result<bool, StoreError>;
    /// Whether reads were answered whose records the log does not hold.
    fn has_pending_reads(&self) -> bool;
    /// See [`Writer::oldest_pending_read`].
    fn oldest_pending_read(&self) -> Option<Instant>;
    /// See [`Writer::when_reads_wait`].
    fn when_reads_wait(&self, tell: Box<dyn Fn() + Send + Sync>);
    /// Writes the queue, then the reads the log does not hold yet. The
    /// caller holds the turn.
    fn sync_reads(&self) -> Result<(), StoreError>;
    /// Whether any cell is beside a tree, waiting or handed over.
    #[cfg(test)]
    fn has_cells_beside_the_trees(&self) -> bool;
}

struct Core<S: Storage, C: Clock> {
    turns: Turns,
    /// `None` once stopped.
    store: Mutex<Option<Store<S, C>>>,
    published: Published,
    /// Whether the store follows another: its records come from there,
    /// and every write sent here is refused.
    is_following: bool,
    /// Whether the store holds puts the log does not, kept here so that
    /// asking does not wait for the store.
    has_unsynced_puts: AtomicBool,
    /// Whether the store holds half of what it may ahead of the disk.
    is_filling: AtomicBool,
    /// Whether the log refused puts that were already answered.
    lost_answered_puts: AtomicBool,
    /// How many records the log holds, kept here so that whoever waits
    /// for more does not hold the store while waiting.
    records: Mutex<u64>,
    /// Told whenever `records` grows.
    grew: Condvar,
    /// How many records the log held once its last erasure was written,
    /// or 0 if nothing was erased: no erasure is the log's 0th record.
    erased_through: AtomicU64,
    /// What replicas hold, if a write is answered only once one holds
    /// it.
    replicas: Option<Replicas>,
    /// How long a thread that must not sleep looks for the turn.
    look_for_the_turn: Duration,
    /// How many puts were held by the thread that read them.
    held_early: AtomicU64,
    /// Where puts are held while the ones before them are being
    /// synced, which holds the store for as long as the disk takes;
    /// `None` at any other time.
    aside: Mutex<Option<Aside>>,
    /// Whether `aside` holds one, so that asking costs no lock.
    is_aside_open: AtomicBool,
    /// The thread that puts cells into the trees, if there is one.
    tree: OnceLock<TreeHand>,
    /// Reads answered under a token by the threads that serve, held here
    /// so that noting one never waits for the store, which is held for as
    /// long as a sync takes. Moved to the store before it writes.
    reads: Mutex<Noted>,
    /// Whether the store holds reads the log does not, as of the last
    /// write.
    store_has_reads: AtomicBool,
    /// When the oldest of the reads the store holds was noted.
    store_reads_since: Mutex<Option<Instant>>,
    /// How many bytes of reads the store holds, as of the last look.
    store_reads_len: AtomicUsize,
    /// Told whenever reads come to wait in the store, whichever thread
    /// moved them there: whoever keeps the time they must be synced by.
    when_reads_wait: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// Whether the log takes no more records, so no read can be recorded.
    refuses_reads: AtomicBool,
}

/// Reads noted by the threads that serve, and when the oldest was.
#[derive(Default)]
struct Noted {
    reads: ReadBatch,
    since: Option<Instant>,
}

impl<S: Storage, C: Clock> Core<S, C> {
    fn write(&self, group: Vec<Job>) {
        if self.replicas.as_ref().is_some_and(Replicas::is_behind) {
            for job in group {
                job.answer.fill(Err(StoreError::NoReplica));
            }
            return;
        }
        let mut store = lock(&self.store);
        let Some(held) = store.as_mut() else {
            for job in group {
                job.answer.fill(Err(StoreError::Stopped));
            }
            return;
        };
        let before = held.log_records();
        let moved = self.move_reads(held);
        let answers = write_group(held, group, &self.published, |store| {
            self.tend_the_tree(store);
        });
        self.note_unsynced(held);
        self.tell_if_reads_wait(moved);
        let after = held.log_records();
        // Not held while waiting: answering a replica reads the store.
        drop(store);
        // A write sent again under its `once` is answered with a commit
        // already in the log and writes no record; it is answered as made
        // only once a replica holds the log up to here, as a write is.
        let names_a_commit = answers
            .iter()
            .any(|(_, answer)| matches!(answer, Ok(id) if *id != NO_COMMIT));
        let waits = after > before || names_a_commit;
        let is_held = !waits || self.wait_for_a_replica(after);
        for (slot, answer) in answers {
            slot.fill(match answer {
                Ok(_) if !is_held => Err(StoreError::NotReplicated),
                answer => answer,
            });
        }
    }

    /// Waits until a replica holds the first `records` records, if the
    /// store waits for replicas, and returns whether one does. The
    /// caller holds the turn and not the store.
    fn wait_for_a_replica(&self, records: u64) -> bool {
        match &self.replicas {
            Some(replicas) => self.turns.lend_while(|| replicas.wait_for(records)),
            None => true,
        }
    }

    /// Has the cells the last writes left beside the trees put in, by
    /// the thread kept for it or here. Readers find them either way.
    fn tend_the_tree(&self, store: &mut Store<S, C>) {
        if let Some(tree) = self.tree.get() {
            tree.tend(store, !self.turns.has_queued());
        }
    }

    /// Takes in a tree the thread for it made, has readers read it, and
    /// returns the cells that waited meanwhile, for the thread to put in
    /// next.
    fn take_in_entered(&self, entered: Entered) -> Option<Entering> {
        let mut held = lock(&self.store);
        let store = held.as_mut()?;
        let let_go = store.take_in_entered(entered);
        let next = self.tree.get()?.next(store, !self.turns.has_queued());
        self.publish(store);
        drop(held);
        // Dropped with the store let go: it may take as long as the
        // tree took to make.
        drop(let_go);
        next
    }

    /// Writes everything queued. The caller holds the turn.
    fn write_queue(&self) {
        self.write_queue_then(&mut || {});
    }

    /// As [`Core::write_queue`], calling `after_each` once each group
    /// written is answered: whoever waits for a group need not wait for
    /// the groups queued behind it to reach the disk too.
    fn write_queue_then(&self, after_each: &mut dyn FnMut()) {
        loop {
            let group = self.turns.next_group();
            if group.is_empty() {
                return;
            }
            self.write(group);
            after_each();
        }
    }

    /// See [`Writer::hold_early`].
    fn hold_early(&self, puts: Vec<Edit>, has_writes_out: bool) -> Result<HeldEarly, Vec<Edit>> {
        if !self.answers_puts_early() {
            return Err(puts);
        }
        // Puts of a connection whose earlier writes are still queued
        // must not be applied ahead of them.
        let puts = if has_writes_out {
            puts
        } else {
            match self.hold_aside(puts) {
                Ok(held) => return Ok(held),
                Err(puts) => puts,
            }
        };
        let _turn = match self.turns.take_if_idle(self.look_for_the_turn) {
            Looked::Free(turn) => turn,
            Looked::Taken => return Err(puts),
            Looked::HeldPutsAreWritten if has_writes_out => return Err(puts),
            // Queued, the puts would wait behind that write for as long
            // as the disk takes; it is about to hold puts beside the
            // store, where they are answered.
            Looked::HeldPutsAreWritten => return self.hold_aside_once_open(puts),
        };
        let mut store = lock(&self.store);
        let Some(store) = store.as_mut() else {
            return Err(puts);
        };
        let count = puts.len() as u64;
        let had_unsynced = store.has_unsynced_puts();
        let was_filling = store.is_filling_with_unsynced_puts();
        // No view is published: these puts make no key, and the map
        // they change is the one every view reads already.
        let held = match store.hold_sealed(puts) {
            Ok(None) => {
                let is_filling = store.is_filling_with_unsynced_puts();
                self.is_filling.store(is_filling, Ordering::Release);
                HeldEarly::Held {
                    must_tell: !had_unsynced || (is_filling && !was_filling),
                }
            }
            Ok(Some(puts)) => return Err(puts),
            Err(error) => HeldEarly::Refused(error),
        };
        if matches!(held, HeldEarly::Held { .. }) {
            self.held_early.fetch_add(count, Ordering::Relaxed);
            self.has_unsynced_puts.store(true, Ordering::Release);
        }
        Ok(held)
    }

    /// Whether puts may be answered before they are written. A store
    /// that follows refuses writes, and one that waits for replicas may
    /// have to: both are for the thread that writes to say.
    fn answers_puts_early(&self) -> bool {
        !self.is_following && self.replicas.is_none()
    }

    /// Holds `puts` beside the store while it syncs the puts before
    /// them, or gives them back if it is not syncing.
    fn hold_aside(&self, puts: Vec<Edit>) -> Result<HeldEarly, Vec<Edit>> {
        if !self.is_aside_open.load(Ordering::Acquire) {
            return Err(puts);
        }
        let count = puts.len() as u64;
        let mut aside = lock(&self.aside);
        let Some(open) = aside.as_mut() else {
            return Err(puts);
        };
        match open.hold(puts) {
            Some(puts) => Err(puts),
            None => {
                self.held_early.fetch_add(count, Ordering::Relaxed);
                // Whoever syncs looks again when its sync ends.
                Ok(HeldEarly::Held { must_tell: false })
            }
        }
    }

    /// As [`Core::hold_aside`], for puts that found the turn taken to
    /// write the held puts before that write had made the place beside
    /// the store: they look for it for as long as they would for the
    /// turn. It is a few instructions away unless something queued is
    /// written first, and then the puts are queued behind it.
    fn hold_aside_once_open(&self, puts: Vec<Edit>) -> Result<HeldEarly, Vec<Edit>> {
        let since = Instant::now();
        while !self.is_aside_open.load(Ordering::Acquire) {
            if since.elapsed() >= self.look_for_the_turn {
                return Err(puts);
            }
            std::hint::spin_loop();
        }
        self.hold_aside(puts)
    }

    fn publish(&self, store: &Store<S, C>) {
        let view = Arc::new(store.view());
        *self
            .published
            .write()
            .unwrap_or_else(PoisonError::into_inner) = view;
    }

    /// Tells whoever waits for more records how many there are now.
    fn note_records(&self, store: &Store<S, C>) {
        self.erased_through
            .store(store.erased_through().unwrap_or(0), Ordering::Release);
        let now = store.log_records();
        let mut records = lock(&self.records);
        if *records != now {
            *records = now;
            self.grew.notify_all();
        }
    }

    fn wait_for_records(&self, after: u64, at_most: Duration) -> bool {
        let records = lock(&self.records);
        let (records, _) = self
            .grew
            .wait_timeout_while(records, at_most, |records| *records <= after)
            .unwrap_or_else(PoisonError::into_inner);
        *records > after
    }

    /// Moves the reads noted so far to the store, to go with what it
    /// writes next. The caller holds the store.
    fn move_reads(&self, store: &mut Store<S, C>) -> bool {
        let mut noted = lock(&self.reads);
        let moves = !noted.reads.is_empty();
        if let Some(since) = noted.since.take() {
            lock(&self.store_reads_since).get_or_insert(since);
        }
        store.hold_answered_reads(&mut noted.reads);
        drop(noted);
        // Said at once, not after the write: whoever looks meanwhile must
        // find them, in the store if no longer beside it.
        self.note_reads_held(store);
        moves
    }

    /// Tells whoever keeps the time reads must be synced by, if reads
    /// moved to the store by this thread are still waiting there once
    /// it wrote: a group that wrote no record leaves them.
    fn tell_if_reads_wait(&self, moved: bool) {
        if moved
            && self.store_has_reads.load(Ordering::Acquire)
            && let Some(tell) = self.when_reads_wait.get()
        {
            tell();
        }
    }

    /// Notes whether the store holds reads for the log, and how many.
    fn note_reads_held(&self, store: &Store<S, C>) {
        let has_reads = store.has_pending_reads();
        if !has_reads {
            *lock(&self.store_reads_since) = None;
        }
        self.store_reads_len
            .store(store.pending_reads_len(), Ordering::Release);
        self.store_has_reads.store(has_reads, Ordering::Release);
    }

    /// When the oldest read the log does not hold was noted.
    fn oldest_pending_read(&self) -> Option<Instant> {
        let noted = lock(&self.reads).since;
        let held = if self.store_has_reads.load(Ordering::Acquire) {
            *lock(&self.store_reads_since)
        } else {
            None
        };
        match (noted, held) {
            (Some(noted), Some(held)) => Some(noted.min(held)),
            (noted, held) => noted.or(held),
        }
    }

    fn note_unsynced(&self, store: &Store<S, C>) {
        self.note_records(store);
        self.note_reads_held(store);
        self.refuses_reads
            .store(store.refuses_records(), Ordering::Release);
        self.has_unsynced_puts
            .store(store.has_unsynced_puts(), Ordering::Release);
        self.is_filling
            .store(store.is_filling_with_unsynced_puts(), Ordering::Release);
        self.lost_answered_puts
            .store(store.lost_answered_puts(), Ordering::Release);
    }

    /// Writes the puts held ahead of the disk. With `takes_more`, the
    /// puts that come while the disk takes them are held beside the
    /// store and are in it, not yet written, when this returns.
    fn sync_puts(&self, takes_more: bool) -> Result<(), StoreError> {
        self.write_queue();
        let mut store = lock(&self.store);
        let store = store.as_mut().ok_or(StoreError::Stopped)?;
        if takes_more && self.answers_puts_early() && store.has_unsynced_puts() {
            let mut aside = lock(&self.aside);
            *aside = store.aside();
            self.is_aside_open.store(aside.is_some(), Ordering::Release);
        }
        if store.has_unsynced_puts() {
            // Written with the puts, whose sync this thread waits for.
            let _ = self.move_reads(store);
        }
        let synced = store.sync_puts();
        // Closed before the store is let go: a put that finds it shut
        // waits for the store, and so comes after the ones taken in.
        self.is_aside_open.store(false, Ordering::Release);
        if let Some(aside) = lock(&self.aside).take() {
            store.take_in(aside);
        }
        self.note_unsynced(store);
        synced
    }

    /// Writes the queue, then the reads not yet in the log. The caller
    /// holds the turn.
    fn sync_reads_now(&self) -> Result<(), StoreError> {
        self.write_queue();
        let mut held = lock(&self.store);
        let store = held.as_mut().ok_or(StoreError::Stopped)?;
        // Synced here and now, so nobody need be told.
        let _ = self.move_reads(store);
        let synced = store.sync_reads();
        self.note_unsynced(store);
        synced
    }

    /// See [`Writer::note_read`].
    fn note_read(&self, read: &Read<'_>) -> Result<bool, StoreError> {
        if self.is_following {
            return Err(StoreError::ReadOnReplica);
        }
        if self.refuses_reads.load(Ordering::Acquire) {
            return Err(StoreError::ReadNotRecorded);
        }
        if ReadBatch::longest_len(read) > super::MAX_READ_LEN {
            return Err(StoreError::ReadTooLarge);
        }
        let mut noted = lock(&self.reads);
        // What waits beside the store and in it, together.
        let held = noted.reads.byte_len() + self.store_reads_len.load(Ordering::Acquire);
        if held >= super::MAX_PENDING_READS_LEN {
            return Err(StoreError::ReadNotRecorded);
        }
        // The first since the reads were last moved to the store: whoever
        // moved them may not be the thread that keeps the time.
        let is_first = noted.reads.is_empty();
        if is_first {
            noted.since = Some(Instant::now());
        }
        noted.reads.push(read);
        Ok(is_first)
    }

    /// Writes what is queued, and the puts answered before they were on
    /// disk, and takes the store out.
    fn stop(&self) -> Option<Store<S, C>> {
        let _turn = self.turns.take();
        // If the log refuses them, it refuses every write from then on:
        // whoever takes the store finds that out from the store itself.
        let _ = self.sync_puts(false);
        // So do the reads: a read answered is recorded unless the log
        // refuses it.
        let _ = self.sync_reads_now();
        let mut store = lock(&self.store).take()?;
        // Whoever takes it has no thread to put cells into its trees.
        store.let_cells_wait(0);
        Some(store)
    }
}

impl<S, C> Engine for Core<S, C>
where
    S: Storage + Send + 'static,
    C: Clock + Send + 'static,
{
    fn turns(&self) -> &Turns {
        &self.turns
    }

    fn write(&self, group: Vec<Job>) {
        Core::write(self, group);
    }

    fn write_queue(&self) {
        Core::write_queue(self);
    }

    fn write_queue_then(&self, after_each: &mut dyn FnMut()) {
        Core::write_queue_then(self, after_each);
    }

    fn hold_early(&self, puts: Vec<Edit>, has_writes_out: bool) -> Result<HeldEarly, Vec<Edit>> {
        Core::hold_early(self, puts, has_writes_out)
    }

    fn puts_held_early(&self) -> u64 {
        self.held_early.load(Ordering::Relaxed)
    }

    fn inspect(&self, question: Question<'_>) -> bool {
        self.write_queue();
        self.look(question)
    }

    fn look(&self, question: Question<'_>) -> bool {
        // Cells may be beside the trees: the store reads them where
        // they are, and a question that needs a whole tree has them put
        // into a copy of it. Putting them in for every question would
        // hold up the writers for a key's history, which needs none.
        match lock(&self.store).as_ref() {
            Some(store) => {
                question(store);
                true
            }
            None => false,
        }
    }

    fn review(&self, decision: Decision<'_>) -> Result<(), StoreError> {
        self.write_queue();
        if self.replicas.as_ref().is_some_and(Replicas::is_behind) {
            return Err(StoreError::NoReplica);
        }
        let mut store = lock(&self.store);
        let held = store.as_mut().ok_or(StoreError::Stopped)?;
        let before = held.log_records();
        // A merge reads whole trees, more than once.
        held.settle();
        decision(held);
        self.tend_the_tree(held);
        // An approval moves main; readers see it from here on.
        self.publish(held);
        self.note_unsynced(held);
        let after = held.log_records();
        drop(store);
        if after == before || self.wait_for_a_replica(after) {
            Ok(())
        } else {
            Err(StoreError::NotReplicated)
        }
    }

    fn replica_holds(&self, held: u64) {
        if let Some(replicas) = &self.replicas {
            replicas.holds(held, *lock(&self.records));
        }
    }

    fn replicas(&self) -> Option<(u64, bool)> {
        self.replicas
            .as_ref()
            .map(|replicas| (replicas.held(), replicas.is_behind()))
    }

    fn back_up(&self, turn: BackupTurn<'_>) -> bool {
        match lock(&self.store).as_mut() {
            Some(store) => {
                turn(store);
                true
            }
            None => false,
        }
    }

    fn feed(&self, turn: FeedTurn<'_>) -> bool {
        match lock(&self.store).as_mut() {
            Some(store) => {
                turn(store);
                true
            }
            None => false,
        }
    }

    fn is_following(&self) -> bool {
        self.is_following
    }

    fn follow(&self, turn: FollowTurn<'_>) -> bool {
        match lock(&self.store).as_mut() {
            Some(store) => {
                let before = store.log_records();
                turn(store);
                // Readers see the records taken in from here on.
                if store.log_records() != before {
                    self.publish(store);
                    self.note_records(store);
                    self.tend_the_tree(store);
                }
                true
            }
            None => false,
        }
    }

    fn wait_for_records(&self, after: u64, at_most: Duration) -> bool {
        Core::wait_for_records(self, after, at_most)
    }

    fn records(&self) -> u64 {
        *lock(&self.records)
    }

    fn erased_through(&self) -> Option<u64> {
        Some(self.erased_through.load(Ordering::Acquire)).filter(|&at| at != 0)
    }

    fn has_unsynced_puts(&self) -> bool {
        self.has_unsynced_puts.load(Ordering::Acquire)
    }

    fn sync_puts(&self) -> Result<(), StoreError> {
        Core::sync_puts(self, true)
    }

    fn should_sync_puts_now(&self) -> bool {
        self.is_filling.load(Ordering::Acquire)
    }

    fn lost_answered_puts(&self) -> bool {
        self.lost_answered_puts.load(Ordering::Acquire)
    }

    fn note_read(&self, read: &Read<'_>) -> Result<bool, StoreError> {
        Core::note_read(self, read)
    }

    fn has_pending_reads(&self) -> bool {
        self.store_has_reads.load(Ordering::Acquire) || !lock(&self.reads).reads.is_empty()
    }

    fn oldest_pending_read(&self) -> Option<Instant> {
        Core::oldest_pending_read(self)
    }

    fn when_reads_wait(&self, tell: Box<dyn Fn() + Send + Sync>) {
        // Set once, by whoever serves; a second is not taken.
        let _ = self.when_reads_wait.set(tell);
    }

    fn sync_reads(&self) -> Result<(), StoreError> {
        Core::sync_reads_now(self)
    }

    #[cfg(test)]
    fn has_cells_beside_the_trees(&self) -> bool {
        lock(&self.store)
            .as_ref()
            .is_some_and(|store| store.cells_waiting() > 0 || store.has_cells_entering())
    }
}

/// Holds a store that many threads write to, grouping their commits.
pub struct Committer<S: Storage, C: Clock> {
    core: Arc<Core<S, C>>,
}

/// The latest view. Replacing it swaps one pointer, so readers wait on the
/// lock no longer than that.
type Published = Arc<RwLock<Arc<View>>>;

/// Sends commits to a [`Committer`]. Cheap to clone, one per writer thread.
#[derive(Clone)]
pub struct Writer {
    engine: Arc<dyn Engine>,
}

/// Reads the views a [`Committer`] publishes. Cheap to clone, and still
/// reads the last view once the committer has stopped.
#[derive(Clone)]
pub struct Reader {
    published: Published,
}

impl<S, C> Committer<S, C>
where
    S: Storage + Send + 'static,
    C: Clock + Send + 'static,
{
    pub fn start(store: Store<S, C>) -> Self {
        Self::with(store, false, None)
    }

    /// Holds a store that answers a commit, a put to a table that is
    /// synced, or a decision only once a replica has said it holds it,
    /// and waits `limit` for that. A write nobody held in time is
    /// answered [`StoreError::NotReplicated`]: it is in this store's log
    /// all the same. Writes after it are refused unwritten
    /// ([`StoreError::NoReplica`]) until a replica holds everything.
    /// Puts answered before they are on disk do not wait.
    pub fn start_waiting_for_a_replica(store: Store<S, C>, limit: Duration) -> Self {
        Self::with(store, false, Some(Replicas::new(limit)))
    }

    /// Holds a store that follows another: its records are taken in
    /// through a writer ([`Follower`]), and commits, puts and decisions
    /// sent to it are refused, whoever sends them. A store that also
    /// wrote for itself would hold records its primary does not, and
    /// could be sent nothing more.
    pub fn start_following(store: Store<S, C>) -> Self {
        Self::with(store, true, None)
    }

    /// Starts the thread that puts cells into the trees, and lets the
    /// store's cells wait for it. If there cannot be one more thread the
    /// store goes on putting each record's cells in itself.
    fn with_a_thread_for_the_trees(self) -> Self {
        if let Some(hand) = TreeHand::start(Arc::downgrade(&self.core)) {
            let _ = self.core.tree.set(hand);
            if let Some(store) = lock(&self.core.store).as_mut() {
                store.let_cells_wait(CELLS_THAT_MAY_WAIT);
            }
        }
        self
    }

    fn with(store: Store<S, C>, is_following: bool, replicas: Option<Replicas>) -> Self {
        let published = Arc::new(RwLock::new(Arc::new(store.view())));
        let records = store.log_records();
        let erased_through = store.erased_through().unwrap_or(0);
        Self {
            core: Arc::new(Core {
                turns: Turns::default(),
                store: Mutex::new(Some(store)),
                published,
                is_following,
                has_unsynced_puts: AtomicBool::new(false),
                is_filling: AtomicBool::new(false),
                lost_answered_puts: AtomicBool::new(false),
                records: Mutex::new(records),
                grew: Condvar::new(),
                erased_through: AtomicU64::new(erased_through),
                replicas,
                look_for_the_turn: look_for_the_turn_with(
                    std::thread::available_parallelism().map_or(1, usize::from),
                ),
                held_early: AtomicU64::new(0),
                aside: Mutex::new(None),
                is_aside_open: AtomicBool::new(false),
                tree: OnceLock::new(),
                reads: Mutex::new(Noted::default()),
                store_has_reads: AtomicBool::new(false),
                store_reads_since: Mutex::new(None),
                store_reads_len: AtomicUsize::new(0),
                when_reads_wait: OnceLock::new(),
                refuses_reads: AtomicBool::new(false),
            }),
        }
        .with_a_thread_for_the_trees()
    }

    pub fn writer(&self) -> Writer {
        Writer {
            engine: Arc::clone(&self.core) as Arc<dyn Engine>,
        }
    }

    pub fn reader(&self) -> Reader {
        Reader {
            published: Arc::clone(&self.core.published),
        }
    }

    /// Writes and answers every commit sent before this call, then gives
    /// the store back. Commits sent afterwards are refused with `Stopped`.
    pub fn stop(self) -> Store<S, C> {
        self.core.stop().expect("only stop and drop take the store")
    }
}

impl<S: Storage, C: Clock> Drop for Committer<S, C> {
    fn drop(&mut self) {
        // Commits already sent are written, as they were when a thread
        // wrote them; `stop` has left nothing to do.
        drop(self.core.stop());
    }
}

impl Writer {
    /// Writes `edits` to `branch` as one commit and returns its id once it
    /// is durable, as [`Store::commit`] does.
    pub fn commit(
        &self,
        branch: &str,
        edits: Vec<Edit>,
        provenance: Provenance,
    ) -> Result<CommitId, StoreError> {
        self.send(branch, edits, provenance).wait()
    }

    /// Queues a commit without waiting for it, so commits sent one after
    /// another can share a sync. They are written in the order sent, once
    /// one of them, or any other, is waited for.
    pub fn send(&self, branch: &str, edits: Vec<Edit>, provenance: Provenance) -> Pending {
        let (request, len) = commit_request(branch, edits, provenance);
        self.queue(request, len)
    }

    /// As [`Writer::send`], for a commit made only if a key holds on
    /// `branch` what the writer expects. The key is read when the commit
    /// is applied, after every write queued before it and before any
    /// queued after: of the writers that expect one value and write
    /// another, or that expect nothing and write a value, one is
    /// answered with a commit, and the rest with
    /// [`StoreError::NotEqual`] and what the key holds instead.
    pub fn send_if(
        &self,
        branch: &str,
        edits: Vec<Edit>,
        provenance: Provenance,
        expected: Expected,
    ) -> Pending {
        let (request, len) = commit_request(branch, edits, provenance);
        self.queue(Request::If(expected, Box::new(request)), len)
    }

    /// As [`Writer::send`], for edits whose values
    /// [`View::sealed_early`](super::View::sealed_early) sealed: the
    /// store holds them as they are.
    /// They are refused, with [`StoreError::SealedBeforeErasure`] and
    /// nothing written, if their subject's key was erased meanwhile.
    pub fn send_sealed(&self, branch: &str, edits: Vec<Edit>, provenance: Provenance) -> Pending {
        let request = CommitRequest {
            branch: branch.to_owned(),
            edits,
            provenance,
            once: None,
        };
        let len = len_of(&request);
        self.queue(Request::SealedCommit(request), len)
    }

    /// As [`Writer::send`] or [`Writer::send_if`], for a commit asked for
    /// as a whole: one that names itself with a `once` is written once
    /// however many times it is sent, and answered with the same commit
    /// each time (see [`Store::commit_request`]).
    pub fn send_request(&self, request: CommitRequest, expected: Option<Expected>) -> Pending {
        let (request, len) = request_of(request);
        match expected {
            None => self.queue(request, len),
            Some(expected) => self.queue(Request::If(expected, Box::new(request)), len),
        }
    }

    /// As [`Writer::put`], for puts made only if a key of a table that
    /// keeps no history holds what the writer expects, read as
    /// [`Writer::send_if`] reads it. They are answered once durable,
    /// also to a plain-async table: the writer that is told it won must
    /// not find after a power cut that it did not.
    pub fn put_if(&self, edits: Vec<Edit>, expected: Expected) -> PendingPut {
        let len = edits_len(&edits);
        let request = Request::If(expected, Box::new(Request::Put(edits)));
        PendingPut(self.queue(request, len))
    }

    /// Queues writes to tables that keep no history, as [`Store::put`]
    /// makes them, without waiting. They are written in the order sent
    /// among everything else queued, with the same sync.
    pub fn put(&self, edits: Vec<Edit>) -> PendingPut {
        let len = edits_len(&edits);
        PendingPut(self.queue(Request::Put(edits), len))
    }

    fn queue(&self, request: Request, len: usize) -> Pending {
        let answer = Arc::new(Slot::default());
        if self.engine.is_following() {
            answer.fill(Err(StoreError::ReadOnly));
        } else {
            self.engine.turns().queue(Job {
                waits_for_the_disk: !matches!(request, Request::SealedPut(_)),
                request,
                len,
                answer: Arc::clone(&answer),
            });
        }
        Pending {
            answer,
            engine: Arc::clone(&self.engine),
        }
    }

    /// Writes every commit queued so far and answers them, on this thread.
    /// For a thread kept for that, so that the threads that sent the
    /// commits need not wait for the sync: they ask each [`Pending`] with
    /// [`Pending::poll`] afterwards.
    pub fn write_queued(&self) {
        let _turn = self.engine.turns().take_to_write_the_queue();
        self.engine.write_queue();
    }

    /// As [`Writer::write_queued`], calling `after_each` once each group
    /// written is answered. Nothing is called if nothing was queued.
    pub fn write_queued_then(&self, after_each: &mut dyn FnMut()) {
        let _turn = self.engine.turns().take_to_write_the_queue();
        self.engine.write_queue_then(after_each);
    }

    /// As [`Writer::put`], for puts [`Writer::hold_early`] gave back:
    /// their values are as the store holds them already.
    pub fn put_sealed(&self, edits: Vec<Edit>) -> PendingPut {
        let len = edits_len(&edits);
        PendingPut(self.queue(Request::SealedPut(edits), len))
    }

    /// Applies `puts` and holds them for the log, on this thread, and
    /// says so at once: for puts to plain-async tables, whose values
    /// [`View::held_early`](super::View::held_early) made ready. For a
    /// thread that serves connections: handing such puts to the thread
    /// that writes and being woken with the answer costs more than
    /// applying them.
    ///
    /// It never waits for the disk, and looks for another thread's turn
    /// to end no longer than a few turns take. The puts come back, for
    /// [`Writer::put_sealed`], if they would have to wait: somebody is
    /// writing, something is queued that they must not go ahead of, or
    /// the store holds as much ahead of the disk as it may.
    ///
    /// While the puts held earlier are being synced, the store is held
    /// for as long as the disk takes; puts are then held beside it and
    /// answered all the same, unless `has_writes_out`: the caller has
    /// writes queued that these must not be applied ahead of.
    pub fn hold_early(
        &self,
        puts: Vec<Edit>,
        has_writes_out: bool,
    ) -> Result<HeldEarly, Vec<Edit>> {
        self.engine.hold_early(puts, has_writes_out)
    }

    /// How many puts [`Writer::hold_early`] has held since the committer
    /// started.
    pub fn puts_held_early(&self) -> u64 {
        self.engine.puts_held_early()
    }

    /// Whether puts to plain-async tables were answered that are not on
    /// disk yet, as of the last group written.
    pub fn has_unsynced_puts(&self) -> bool {
        self.engine.has_unsynced_puts()
    }

    /// Whether half of what may be held ahead of the disk is held, as
    /// of the last put held or group written. [`Writer::sync_puts`] is
    /// then worth calling before its time: the puts that come while it
    /// writes are answered, where a put that finds no room waits for
    /// the disk, and every put behind it.
    pub fn should_sync_puts_now(&self) -> bool {
        self.engine.should_sync_puts_now()
    }

    /// Whether the log refused puts that were already answered: by a
    /// call to [`Writer::sync_puts`], or by any write that carried them.
    /// Readers see those values and no restart will bring them back, so
    /// whoever serves should say so and stop.
    pub fn lost_answered_puts(&self) -> bool {
        self.engine.lost_answered_puts()
    }

    /// Writes everything queued, then the puts answered before they were
    /// on disk, and returns once they are durable. Puts that
    /// [`Writer::hold_early`] answers meanwhile are not among them:
    /// [`Writer::has_unsynced_puts`] says afterwards whether there are
    /// any. An error means memory
    /// is ahead of the disk for good: the log takes no more writes, and
    /// what was answered and not written is lost when the process ends.
    pub fn sync_puts(&self) -> Result<(), StoreError> {
        let _turn = self.engine.turns().take_to_write_held_puts();
        self.engine.sync_puts()
    }

    /// Notes a read made under a capability token, to be recorded in the
    /// log with the next group written or by [`Writer::sync_reads`]. It
    /// costs copying the read's fields under a lock no sync holds, and
    /// never waits for the disk. Says whether it is the first read noted
    /// since the reads were last handed to the store, which may have
    /// happened on any thread: whoever calls `sync_reads` must then hear
    /// of it, and call it within [`READS_SYNC_WITHIN`](super::READS_SYNC_WITHIN)
    /// unless a write carries it sooner.
    ///
    /// Refused, and the read is not to be answered, if it could not be
    /// recorded: the log takes no more records, or holds as many reads
    /// ahead of it as it may; or the store follows another, writes
    /// nothing of its own, and so cannot record it
    /// ([`StoreError::ReadOnReplica`]).
    pub fn note_read(&self, read: &Read<'_>) -> Result<bool, StoreError> {
        self.engine.note_read(read)
    }

    /// Whether reads were answered whose records the log does not hold.
    pub fn has_pending_reads(&self) -> bool {
        self.engine.has_pending_reads()
    }

    /// When the oldest read whose record the log does not hold was
    /// noted, as near as a group handing reads to the store tells: a
    /// read is never older than this says. `None` if every read is in
    /// the log.
    pub fn oldest_pending_read(&self) -> Option<Instant> {
        self.engine.oldest_pending_read()
    }

    /// Has `tell` called whenever reads come to wait in the store for the
    /// log, whichever thread moved them there: a group written on any
    /// thread hands over the reads noted beside the store, and one that
    /// writes no record leaves them waiting. For whoever calls
    /// [`Writer::sync_reads`] in time, so that it never sleeps while reads
    /// wait. Set once; a second call is ignored.
    pub fn when_reads_wait(&self, tell: impl Fn() + Send + Sync + 'static) {
        self.engine.when_reads_wait(Box::new(tell));
    }

    /// Writes everything queued, then the reads noted and not yet in the
    /// log, and returns once they are durable.
    pub fn sync_reads(&self) -> Result<(), StoreError> {
        let _turn = self.engine.turns().take();
        self.engine.sync_reads()
    }

    /// Answers `question` from the store once the commits sent before it
    /// are written. It waits behind their sync, so it suits a person
    /// reading the history, not a hot path; reads of live values go
    /// through a [`Reader`].
    ///
    /// One case differs, in a store that answers a write only once a
    /// replica holds it. While a write waits for a replica, the question
    /// is answered from what is written by then, that write included,
    /// and commits queued behind it are not waited for: a replica that
    /// has gone would hold every question as long as it holds the write.
    pub fn ask<T>(&self, question: impl FnOnce(&dyn Inspect) -> T) -> Result<T, StoreError> {
        let mut answer = None;
        let question: Question<'_> = Box::new(|store| answer = Some(question(store)));
        match self.engine.turns().take_to_read() {
            Some(_turn) => self.engine.inspect(question),
            None => self.engine.look(question),
        };
        answer.ok_or(StoreError::Stopped)
    }

    /// Carries out `decision` on the store once the commits sent before it
    /// are written, and publishes the view after it.
    pub fn decide<T>(&self, decision: impl FnOnce(&mut dyn Review) -> T) -> Result<T, StoreError> {
        if self.engine.is_following() {
            return Err(StoreError::ReadOnly);
        }
        let mut answer = None;
        let _turn = self.engine.turns().take();
        self.engine
            .review(Box::new(|store| answer = Some(decision(store))))?;
        answer.ok_or(StoreError::Stopped)
    }
}

/// A commit as a request, and the bytes it adds to a group's payload.
fn commit_request(branch: &str, edits: Vec<Edit>, provenance: Provenance) -> (Request, usize) {
    request_of(CommitRequest {
        branch: branch.to_owned(),
        edits,
        provenance,
        once: None,
    })
}

/// A commit asked for as a whole, and the bytes it adds to a group's
/// payload.
fn request_of(request: CommitRequest) -> (Request, usize) {
    let len = len_of(&request);
    (Request::Commit(request), len)
}

/// The bytes a commit adds to a group's payload.
fn len_of(request: &CommitRequest) -> usize {
    commit_len(
        &request.branch,
        &request.provenance.who,
        &request.provenance.why,
        request.provenance.approved_by.as_deref(),
        false,
        request.once.as_deref(),
        &request.edits,
    )
}

/// What [`Writer::hold_early`] did with the puts it kept.
#[derive(Debug)]
pub enum HeldEarly {
    /// They are applied, and every reader sees them. `must_tell` if
    /// whoever calls [`Writer::sync_puts`] has to hear of them: they are
    /// the first the log does not hold, and from now it must be called
    /// in time; or with them half of what may be held is, and it should
    /// be called now ([`Writer::should_sync_puts_now`]).
    Held { must_tell: bool },
    /// The store refused them.
    Refused(StoreError),
}

/// How long a thread that must not sleep looks for the turn to write,
/// on a machine with more than one processor. A turn that holds puts for
/// one connection takes a few microseconds, so this is several turns of
/// the other serving threads. Too short, and with two serving threads
/// four puts in five went to the thread that writes after all, which
/// then held the turn for all of them; measured at 20, 100, 500 and
/// 2,000 microseconds, 100 gave the most writes.
const LOOK_FOR_THE_TURN: Duration = Duration::from_micros(100);

/// With one processor, the thread that has the turn cannot end it while
/// this one looks.
fn look_for_the_turn_with(processors: usize) -> Duration {
    if processors > 1 {
        LOOK_FOR_THE_TURN
    } else {
        Duration::ZERO
    }
}

/// A commit sent to a [`Committer`] and not yet answered.
pub struct Pending {
    answer: Arc<Slot>,
    engine: Arc<dyn Engine>,
}

impl Pending {
    /// The answer, if the commit has been written, without waiting or
    /// writing. The answer is given once.
    pub fn poll(&mut self) -> Option<Result<CommitId, StoreError>> {
        self.answer.take()
    }

    /// The commit's id once it is durable. If nobody is writing, this
    /// thread writes: its own commit and every other one queued.
    pub fn wait(self) -> Result<CommitId, StoreError> {
        let turns = self.engine.turns();
        let mut queue = lock(&turns.queue);
        loop {
            // Checked under the queue's lock, which a turn takes to end:
            // an answer left while this thread was not looking is seen
            // here, and one left after it wakes the wait below.
            if let Some(answer) = self.answer.take() {
                return answer;
            }
            if queue.is_taken {
                queue = turns.wait(queue);
                continue;
            }
            {
                let _turn = turns.take_found_free(queue);
                let group = turns.next_group();
                self.engine.write(group);
            }
            queue = lock(&turns.queue);
        }
    }
}

/// Writes to tables without history sent to a [`Committer`] and not yet
/// answered. There is no commit to name, so the answer is only whether
/// they were written.
pub struct PendingPut(Pending);

impl PendingPut {
    /// The answer, if the puts have been written, without waiting or
    /// writing. The answer is given once.
    pub fn poll(&mut self) -> Option<Result<(), StoreError>> {
        self.0.poll().map(|answer| answer.map(drop))
    }

    /// Returns once the puts are durable. If nobody is writing, this
    /// thread writes: its own puts and everything else queued.
    pub fn wait(self) -> Result<(), StoreError> {
        self.0.wait().map(drop)
    }
}

impl Reader {
    /// Every branch as of the latest group written.
    pub fn view(&self) -> Arc<View> {
        // Only a pointer is ever written under the lock, so a writer that
        // panicked holding it cannot have left it half changed.
        Arc::clone(
            &self
                .published
                .read()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

/// Writes a group and publishes the view after it. `tend` is given the
/// store in between: what it does to the trees is in that view.
fn write_group<S: Storage, C: Clock>(
    store: &mut Store<S, C>,
    group: Vec<Job>,
    published: &Published,
    tend: impl FnOnce(&mut Store<S, C>),
) -> Vec<(Arc<Slot>, Answer)> {
    let (requests, slots): (Vec<_>, Vec<_>) = group
        .into_iter()
        .map(|job| (job.request, job.answer))
        .unzip();
    match store.write_requests(requests, true) {
        Ok(answers) => {
            tend(store);
            // Published before any answer is left: a writer that finds its
            // answer must be able to read its write.
            let view = Arc::new(store.view());
            *published.write().unwrap_or_else(PoisonError::into_inner) = view;
            slots.into_iter().zip(answers).collect()
        }
        Err(error) => slots
            .into_iter()
            .map(|slot| (slot, Err(copy(&error))))
            .collect(),
    }
}

/// The same error for every writer in a failed group. An I/O error cannot
/// be cloned, so each gets one of the same kind and message.
fn copy(error: &StoreError) -> StoreError {
    match error {
        StoreError::Log(LogError::Io(io)) => {
            StoreError::Log(LogError::Io(io::Error::new(io.kind(), io.to_string())))
        }
        StoreError::Log(LogError::RecordTooLarge { len }) => {
            StoreError::Log(LogError::RecordTooLarge { len: *len })
        }
        StoreError::Log(LogError::Poisoned) => StoreError::Log(LogError::Poisoned),
        StoreError::ReadOnly => StoreError::ReadOnly,
        other => StoreError::Inconsistent(other.to_string()),
    }
}
