//! Writing the queue with each group applied while the next is synced.
//!
//! A group is written, synced, applied and answered, in that order, and
//! nobody is answered before their write is both durable and in the view.
//! Applying takes the writer as long as a third to a half of the sync,
//! and needs no disk; so once group N is durable, group N+1 is taken and
//! written, its sync is handed to a thread kept for it, and group N is
//! applied, published and answered while the disk works. Group N+1 is
//! applied in turn while N+2 is synced, or once nothing more is queued.
//!
//! Group N+1 is taken before group N is applied only when it reads
//! nothing group N may change (see `Store::may_take_before_applied`):
//! otherwise group N is applied first, and N+1 waits for it as it always
//! did.
//!
//! The store is let go while the sync runs: the thread that puts cells
//! into the trees takes it then. Nobody else can, as the turn is held.

use std::io;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use super::turns::{Job, Slot, lock};
use super::{Answer, Core, copy};
use crate::log::{Storage, SyncElsewhere};
use crate::store::written::{Ahead, Written};
use crate::store::{Clock, Store, StoreError};

/// A group durable and not yet applied, and whom to answer.
pub(super) struct Synced {
    written: Written,
    slots: Vec<Arc<Slot>>,
}

/// Answers to leave once the store is let go.
type Answers = Vec<(Arc<Slot>, Answer)>;

/// How the sync of a record written is made.
enum SyncBy {
    /// On the thread kept for it.
    Handed,
    /// On this thread, without the store held: there is no thread for it.
    Here(SyncElsewhere),
    /// By the store, on this thread: its storage syncs no other way.
    Store,
}

impl<S: Storage, C: Clock> Core<S, C> {
    /// Whether groups may be applied while the next is synced. Not for a
    /// store that waits for replicas, whose writer lets the turn go
    /// while it waits, or for one that follows another and writes
    /// nothing of its own.
    pub(super) fn may_overlap(&self) -> bool {
        self.replicas.is_none() && !self.is_following
    }

    /// As `write_queue_then`, each group applied while the next is
    /// synced. Everything written is applied when this returns.
    pub(super) fn write_queue_overlapping(&self, after_each: &mut dyn FnMut()) {
        let mut synced: Option<Synced> = None;
        loop {
            let group = self.turns.next_group();
            if group.is_empty() {
                if let Some(last) = synced {
                    let answers = self.apply_alone(last);
                    fill(answers);
                    after_each();
                }
                return;
            }
            synced = self.write_beside(group, synced, after_each);
        }
    }

    /// Writes `group` and, while its sync runs, applies and answers
    /// `before`. Returns the group, durable and not yet applied, unless
    /// it was answered without a sync, or refused.
    fn write_beside(
        &self,
        group: Vec<Job>,
        before: Option<Synced>,
        after_each: &mut dyn FnMut(),
    ) -> Option<Synced> {
        let (requests, slots): (Vec<_>, Vec<_>) = group
            .into_iter()
            .map(|job| (job.request, job.answer))
            .unzip();
        let mut held = lock(&self.store);
        let Some(store) = held.as_mut() else {
            drop(held);
            if let Some(before) = before {
                refuse(before.slots, &StoreError::Stopped);
            }
            refuse(slots, &StoreError::Stopped);
            after_each();
            return None;
        };
        let mut answers = Answers::new();
        let mut before = before;
        if before.is_some() && !store.may_take_before_applied(&requests) {
            let first = before.take().expect("checked above");
            answers.extend(self.apply_in(store, first));
        }
        let ahead = store.write_requests_unsynced(requests, true);
        let (written, sync) = match ahead {
            Ok(Ahead::Written(written)) => {
                let sync = self.hand_over(store.sync_elsewhere(), before.is_some());
                (written, sync)
            }
            Ok(Ahead::Answered(answered)) => {
                if let Some(first) = before.take() {
                    answers.extend(self.apply_in(store, first));
                }
                // Early puts were applied as they were taken.
                self.publish(store);
                self.note_unsynced(store);
                answers.extend(slots.into_iter().zip(answered));
                drop(held);
                fill(answers);
                after_each();
                return None;
            }
            Err(error) => {
                if let Some(first) = before.take() {
                    answers.extend(self.apply_in(store, first));
                }
                self.note_unsynced(store);
                drop(held);
                fill(answers);
                refuse(slots, &error);
                after_each();
                return None;
            }
        };
        if let Some(first) = before.take() {
            answers.extend(self.apply_in(store, first));
        }
        drop(held);
        if !answers.is_empty() {
            fill(answers);
            after_each();
        }
        self.confirm(Synced { written, slots }, sync)
    }

    /// Waits for the sync of `synced`'s record and has the log
    /// acknowledge it, or answers its writers with the failure.
    fn confirm(&self, mut synced: Synced, sync: SyncBy) -> Option<Synced> {
        let result = match sync {
            SyncBy::Handed => Some(self.sync_thread().wait()),
            SyncBy::Here(sync) => Some(sync()),
            SyncBy::Store => None,
        };
        let mut held = lock(&self.store);
        let Some(store) = held.as_mut() else {
            drop(held);
            refuse(synced.slots, &StoreError::Stopped);
            return None;
        };
        let result = result.unwrap_or_else(|| store.sync_here());
        let confirmed = store.confirm_written(&mut synced.written, result);
        self.note_unsynced(store);
        drop(held);
        match confirmed {
            Ok(()) => Some(synced),
            Err(error) => {
                refuse(synced.slots, &error);
                None
            }
        }
    }

    /// Applies `synced`, with nothing written behind it.
    fn apply_alone(&self, synced: Synced) -> Answers {
        let mut held = lock(&self.store);
        let Some(store) = held.as_mut() else {
            return refused(synced.slots, &StoreError::Stopped);
        };
        self.apply_in(store, synced)
    }

    /// Applies `synced` and publishes the view after it: its answers
    /// are left only once readers can read the writes.
    fn apply_in(&self, store: &mut Store<S, C>, synced: Synced) -> Answers {
        match store.apply_written(synced.written) {
            Ok(answered) => {
                self.tend_the_tree(store);
                self.publish(store);
                self.note_unsynced(store);
                synced.slots.into_iter().zip(answered).collect()
            }
            Err(error) => refused(synced.slots, &error),
        }
    }

    /// Starts `sync` on the thread kept for it, if there is one and
    /// there is a group to apply meanwhile. With none, waking another
    /// thread would only add its wake-up to the sync: measured on a
    /// 4-processor runner, writers that each wait for their answer
    /// form one group at a time, and lost a tenth of their writes so.
    fn hand_over(&self, sync: Option<SyncElsewhere>, has_work_beside: bool) -> SyncBy {
        let Some(sync) = sync else {
            return SyncBy::Store;
        };
        if !has_work_beside {
            return SyncBy::Here(sync);
        }
        match self.sync_thread.get_or_init(SyncThread::spawn) {
            Some(thread) => {
                thread.start(sync);
                SyncBy::Handed
            }
            None => SyncBy::Here(sync),
        }
    }

    fn sync_thread(&self) -> &SyncThread {
        self.sync_thread
            .get()
            .and_then(Option::as_ref)
            .expect("a sync was handed to it")
    }
}

fn fill(answers: Answers) {
    for (slot, answer) in answers {
        slot.fill(answer);
    }
}

fn refused(slots: Vec<Arc<Slot>>, error: &StoreError) -> Answers {
    slots
        .into_iter()
        .map(|slot| (slot, Err(copy(error))))
        .collect()
}

fn refuse(slots: Vec<Arc<Slot>>, error: &StoreError) {
    fill(refused(slots, error));
}

/// The thread that syncs the log while the writer applies, one sync at
/// a time. It ends when this is dropped.
pub(super) struct SyncThread {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    told: Condvar,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Asked(SyncElsewhere),
    Syncing,
    Done(io::Result<()>),
    Stopping,
}

impl SyncThread {
    /// `None` if there cannot be one more thread.
    fn spawn() -> Option<Self> {
        let shared = Arc::new(Shared::default());
        let theirs = Arc::clone(&shared);
        thread::Builder::new()
            .name("log sync".to_owned())
            .spawn(move || theirs.serve())
            .ok()?;
        Some(Self { shared })
    }

    fn start(&self, sync: SyncElsewhere) {
        let mut state = self.shared.lock();
        debug_assert!(matches!(*state, State::Idle), "one sync at a time");
        *state = State::Asked(sync);
        self.shared.told.notify_all();
    }

    fn wait(&self) -> io::Result<()> {
        let mut state = self.shared.lock();
        loop {
            match std::mem::take(&mut *state) {
                State::Done(result) => return result,
                other => *state = other,
            }
            state = self
                .shared
                .told
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for SyncThread {
    fn drop(&mut self) {
        *self.shared.lock() = State::Stopping;
        self.shared.told.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn serve(&self) {
        let mut state = self.lock();
        loop {
            match std::mem::take(&mut *state) {
                State::Stopping => return,
                State::Asked(sync) => {
                    *state = State::Syncing;
                    drop(state);
                    let result = sync();
                    state = self.lock();
                    if matches!(*state, State::Stopping) {
                        return;
                    }
                    *state = State::Done(result);
                    self.told.notify_all();
                }
                other => *state = other,
            }
            state = self
                .told
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}
