//! The thread that puts cells into the trees.
//!
//! The cells commits write wait beside the tree of their branch and
//! enter it together (see `store::head`). Putting thousands in takes
//! long enough for the writes queued behind it to notice, so whoever
//! writes hands the cells to a thread kept for this and goes on
//! writing. The thread makes the tree, brings it to the store, and
//! takes the cells written meanwhile, until none wait. The cells are
//! read where they wait all the while, so nobody sees the difference but
//! in how long a write takes.
//!
//! Even one cell is handed over once nothing more is queued. Whoever
//! wrote it could put it in for less work than waking a thread, but its
//! answer would wait for that, and so would the next write: handed
//! over, the cell goes into the tree while the next write is on its way
//! to the disk. On a CI runner eight clients got 32,000 to 33,000
//! durable writes a second this way and 22,500 to 23,500 with up to 64
//! cells put in by the writer.
//!
//! The thread hands itself the cells written meanwhile only when nothing
//! is queued: a commit queued is written by somebody, who hands them
//! over after it. So cells stay beside the tree of a store at rest only
//! while a commit sent and never waited for is queued, and go in once
//! the next writer or question writes it. The server's writing thread
//! writes whatever is queued, so a server at rest has none.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, Weak};

use super::Core;
use super::turns::lock;
use crate::log::Storage;
use crate::store::{Clock, Entering, Store};

/// How many cells wait before they are handed over while more writes
/// are queued. While the thread is at work the cells written wait for
/// it, so under load it is handed more than this.
const ENTER_TOGETHER: usize = 8_192;

/// The most cells that wait: past it, whoever writes puts them in and
/// the writes behind it wait. Reached only if the thread falls far
/// behind.
pub(super) const CELLS_THAT_MAY_WAIT: usize = 1 << 20;

pub(super) struct TreeHand {
    out: Mutex<Sender<Entering>>,
    /// Whether cells are with the thread. Changed only by whoever holds
    /// the store.
    is_out: AtomicBool,
    /// Whether the thread has ended, which only a panic in it does while
    /// this is alive.
    is_gone: AtomicBool,
}

/// Says so when the thread ends by a panic.
struct Gone<S: Storage, C: Clock>(Weak<Core<S, C>>);

impl<S: Storage, C: Clock> Drop for Gone<S, C> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        if let Some(hand) = self.0.upgrade().as_ref().and_then(|core| core.tree.get()) {
            hand.is_gone.store(true, Ordering::Release);
        }
    }
}

impl TreeHand {
    /// Starts the thread for the store `core` holds, or returns `None`
    /// if there cannot be one more. It ends when this is dropped.
    pub(super) fn start<S, C>(core: Weak<Core<S, C>>) -> Option<Self>
    where
        S: Storage + Send + 'static,
        C: Clock + Send + 'static,
    {
        let (out, jobs) = mpsc::channel::<Entering>();
        std::thread::Builder::new()
            .name("umbrachyx-tree".to_owned())
            .spawn(move || {
                let gone = Gone(core);
                for mut entering in jobs {
                    // Until no cell waits: nobody else brings the store
                    // the next ones when no write follows.
                    loop {
                        let entered = entering.enter();
                        let Some(core) = gone.0.upgrade() else {
                            return;
                        };
                        match core.take_in_entered(entered) {
                            Some(next) => entering = next,
                            None => break,
                        }
                    }
                }
            })
            .ok()?;
        Some(Self {
            out: Mutex::new(out),
            is_out: AtomicBool::new(false),
            is_gone: AtomicBool::new(false),
        })
    }

    /// Hands over the cells that wait, if there are enough of them, or
    /// if `is_idle`: nothing more is queued. The caller holds the store,
    /// and has just written to it.
    pub(super) fn tend<S: Storage, C: Clock>(&self, store: &mut Store<S, C>, is_idle: bool) {
        if self.is_gone.load(Ordering::Acquire) {
            // From here on the store puts its cells in itself, after
            // each record, as one that has no such thread does.
            return store.let_cells_wait(0);
        }
        if self.is_out.load(Ordering::Relaxed) {
            return;
        }
        let Some(entering) = Self::next_cells(store, is_idle) else {
            return;
        };
        if lock(&self.out).send(entering).is_err() {
            self.is_gone.store(true, Ordering::Release);
            return store.let_cells_wait(0);
        }
        self.is_out.store(true, Ordering::Relaxed);
    }

    /// The thread brought a tree and `store` took it in: the cells that
    /// waited meanwhile, for the thread to go on with, if they are for
    /// it by the same rule. The caller holds the store.
    pub(super) fn next<S: Storage, C: Clock>(
        &self,
        store: &mut Store<S, C>,
        is_idle: bool,
    ) -> Option<Entering> {
        let next = Self::next_cells(store, is_idle);
        self.is_out.store(next.is_some(), Ordering::Relaxed);
        next
    }

    /// The cells for the thread, if enough wait, or any with nothing
    /// queued.
    fn next_cells<S: Storage, C: Clock>(
        store: &mut Store<S, C>,
        is_idle: bool,
    ) -> Option<Entering> {
        let waiting = store.cells_waiting();
        if waiting >= ENTER_TOGETHER || (is_idle && waiting >= trial_enter_min()) {
            return store.hand_cells_over();
        }
        None
    }
}

/// Trial only (#68): how many cells must wait before they are handed
/// over with nothing queued.
fn trial_enter_min() -> usize {
    static MIN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("UMBRACHYX_TRIAL_ENTER_MIN")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1)
            .max(1)
    })
}
