//! A branch's head: its latest commit and the cells it holds.
//!
//! The cells of tables that keep their history are in a tree. Putting a
//! cell there rebuilds the leaf it lands in and every node above, and a
//! cell alone pays for all of it, so the cells commits write wait beside
//! the tree and enter it together: sorted, many to a leaf once enough
//! wait, each node on the way rebuilt once. Whoever reads a key looks
//! among the waiting cells first, so a write is read back the moment it
//! is answered whether or not it is in the tree yet.
//!
//! What a cell replaced is learnt on the same occasion. A commit keeps,
//! for each cell it wrote, which commit wrote the cell before; for a key
//! with no cell waiting that is in the tree, and looking there for each
//! write on its own is one more walk down it. The cells that enter
//! together are looked up together, in key order, just before they go in.
//! A cell handed over and not in yet counts as in the tree for this:
//! by the time the cells behind it go in, it is. Asking the cells handed
//! over about every key written, nearly always to learn the key was not
//! among them, was 8% of what the thread that writes did in a Linux
//! container (`docs/decisions.md`, "The thread that writes does less for
//! each write").
//!
//! Putting them in changes nothing but the tree it makes, so it need not
//! be done by whoever holds the store: a head hands the cells over as an
//! [`Entering`], anyone makes the [`Entered`] of it, and the head takes
//! that in. Meanwhile the cells handed over are read where they are, and
//! the cells written since wait behind them.

use std::borrow::Cow;
use std::sync::Arc;

use super::{Before, CommitId, CommitInfo, writer_of};
use crate::hamt::Hamt;
use crate::tree::{Bytes, Tree};

/// A branch's latest commit, or none yet, and the cells it holds.
#[derive(Debug, Clone)]
pub(super) struct Head {
    pub(super) commit: Option<CommitId>,
    /// The cells of tables that keep their history, but for the ones
    /// beside it.
    state: Tree,
    /// The cells of latest-value tables. A removed key is not kept.
    pub(super) latest: Hamt,
    /// Cells handed over to be put into `state`, until the tree with
    /// them in it is taken in. Newer than the tree's.
    entering: Option<Arc<Cells>>,
    /// Cells written since. Newer than the ones entering.
    waiting: Cells,
}

/// Cells beside a tree: the newest of each key, and the commits to tell
/// what the tree held.
#[derive(Debug, Clone)]
struct Cells {
    cells: Hamt,
    /// For each key, the commit that wrote its first cell among these.
    /// It does not know yet what its cell replaced: the cell under
    /// these, in the tree by the time they go in.
    firsts: Vec<(Bytes, Arc<CommitInfo>)>,
}

impl Default for Cells {
    fn default() -> Self {
        Self {
            cells: Hamt::empty(),
            firsts: Vec::new(),
        }
    }
}

/// Cells on their way into a tree, with the tree: what a head hands over.
#[derive(Debug)]
pub struct Entering {
    branch: String,
    tree: Tree,
    cells: Arc<Cells>,
}

/// The tree with the cells in it, and the cells, which tell whose they
/// are.
#[derive(Debug)]
pub struct Entered {
    branch: String,
    tree: Tree,
    cells: Arc<Cells>,
}

impl Entering {
    /// Has each commit that wrote the first cell of a key keep what the
    /// tree holds for it, then puts the cells in. Reads and makes; the
    /// store is not needed.
    pub fn enter(self) -> Entered {
        let entries = self.cells.cells.sorted_entries();
        // What the tree held for each key is found on the way down that
        // puts the cells in, rather than by a walk of its own.
        let (tree, held) = self.tree.insert_sorted_telling(&entries);
        let mut firsts: Vec<&(Bytes, Arc<CommitInfo>)> = self.cells.firsts.iter().collect();
        firsts.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        // Every first key is among the cells; both are in key order.
        let mut at = 0;
        for (key, info) in firsts {
            while entries[at].0 != *key {
                at += 1;
            }
            let before = match held[at] {
                Some(cell) => Before::WrittenBy(writer_of(cell)),
                None => Before::Nothing,
            };
            if let Some(written) = info.written(key) {
                // Set already only if these cells entered once before,
                // for nothing, and then to the same.
                let _ = written.before.set(before);
            }
        }
        Entered {
            branch: self.branch,
            tree,
            cells: self.cells,
        }
    }
}

impl Entered {
    pub(super) fn branch(&self) -> &str {
        &self.branch
    }
}

impl Head {
    pub(super) fn empty() -> Self {
        Self {
            commit: None,
            state: Tree::empty(),
            latest: Hamt::empty(),
            entering: None,
            waiting: Cells::default(),
        }
    }

    fn entering(&self) -> Option<&Hamt> {
        self.entering.as_ref().map(|entering| &entering.cells)
    }

    /// The newest cell of `key` beside the tree.
    fn beside(&self, key: &[u8]) -> Option<&Bytes> {
        self.waiting
            .cells
            .get(key)
            .or_else(|| self.entering()?.get(key))
    }

    /// The cell `key` holds in a table that keeps its history.
    pub(super) fn held(&self, key: &[u8]) -> Option<&[u8]> {
        self.beside(key)
            .map(|cell| &**cell)
            .or_else(|| self.state.get(key))
    }

    /// What a cell written to `key` now replaces, if a cell of the key
    /// waits. If none does, that is learnt when the cell goes in.
    pub(super) fn before(&self, key: &[u8]) -> Option<Before> {
        let waiting = self.waiting.cells.get(key)?;
        Some(Before::WrittenBy(writer_of(waiting)))
    }

    /// What the first cell of `key` among the cells it waits or enters
    /// with replaced, before those have gone in and noted it: the cell
    /// handed over if that one `is_earlier`, and the tree's if not.
    ///
    /// The cell handed over is the newest of its key there. An earlier
    /// one than the cell asked about was written before that cell's
    /// own batch, and is what it replaced. One that is not is the cell
    /// asked about, or was written after it in the same batch: the cell
    /// asked about is on its way in itself, and replaced the tree's.
    pub(super) fn under(&self, key: &[u8], is_earlier: impl Fn(&[u8]) -> bool) -> Option<&[u8]> {
        let handed_over = self.entering().and_then(|cells| cells.get(key));
        match handed_over {
            Some(cell) if is_earlier(cell) => Some(cell),
            _ => self.state.get(key),
        }
    }

    /// Holds the cells `info` wrote beside the tree.
    pub(super) fn wait(&mut self, cells: Vec<(Bytes, Bytes)>, info: Option<&Arc<CommitInfo>>) {
        for written in info.iter().flat_map(|info| info.history_cells()) {
            if let (None, Some(info)) = (written.before.get(), info) {
                self.waiting
                    .firsts
                    .push((written.key.clone(), Arc::clone(info)));
            }
        }
        for (key, cell) in cells {
            self.waiting.cells.put(key, cell);
        }
    }

    /// How many cells wait, not handed over.
    pub(super) fn waiting_len(&self) -> usize {
        self.waiting.cells.len()
    }

    pub(super) fn has_cells_entering(&self) -> bool {
        self.entering.is_some()
    }

    /// The tree and the cells beside it, newest first, for a view: all
    /// share what they hold and are copied for nothing.
    pub(super) fn parts(&self) -> (Tree, [Hamt; 2]) {
        (
            self.state.clone(),
            [
                self.waiting.cells.clone(),
                self.entering().cloned().unwrap_or_else(Hamt::empty),
            ],
        )
    }

    /// The tree with every cell in it. Made on the spot when cells are
    /// beside it, at the cost of putting them in: [`Head::settle`]
    /// first, where the head can be changed.
    pub(super) fn tree(&self) -> Cow<'_, Tree> {
        let entering = self.entering().cloned().unwrap_or_else(Hamt::empty);
        with_cells(&self.state, [&self.waiting.cells, &entering])
    }

    /// Hands over the waiting cells to be put into the tree, unless none
    /// wait or the ones handed over before are not in yet.
    pub(super) fn hand_over(&mut self, branch: &str) -> Option<Entering> {
        if self.entering.is_some() || self.waiting.cells.is_empty() {
            return None;
        }
        let cells = Arc::new(std::mem::take(&mut self.waiting));
        self.entering = Some(Arc::clone(&cells));
        Some(Entering {
            branch: branch.to_owned(),
            tree: self.state.clone(),
            cells,
        })
    }

    /// Takes in the tree made of the cells handed over, and gives back
    /// the tree it replaces. One made of cells that have entered since
    /// by another way, or of another head's, is left, and given back.
    pub(super) fn take_in(&mut self, mut entered: Entered) -> Entered {
        if self
            .entering
            .as_ref()
            .is_some_and(|entering| Arc::ptr_eq(entering, &entered.cells))
        {
            std::mem::swap(&mut self.state, &mut entered.tree);
            self.entering = None;
        }
        entered
    }

    /// Puts every cell beside the tree into it, here and now. The tree
    /// is as it was when cells were handed over, so doing their work
    /// again notes the same and makes the same.
    pub(super) fn settle(&mut self) {
        if let Some(cells) = self.entering.take() {
            // Handed over and not back: done again here, and what comes
            // back is left.
            self.state = self.entered(cells);
        }
        if !self.waiting.cells.is_empty() {
            let cells = Arc::new(std::mem::take(&mut self.waiting));
            self.state = self.entered(cells);
        }
    }

    fn entered(&self, cells: Arc<Cells>) -> Tree {
        let entering = Entering {
            branch: String::new(),
            tree: self.state.clone(),
            cells,
        };
        entering.enter().tree
    }
}

/// `tree` with the cells beside it in it; `beside` has the newest first.
pub(super) fn with_cells<'a>(tree: &'a Tree, beside: [&Hamt; 2]) -> Cow<'a, Tree> {
    let [newer, older] = beside;
    if newer.is_empty() && older.is_empty() {
        return Cow::Borrowed(tree);
    }
    let tree = tree.insert_sorted(older.sorted_entries());
    Cow::Owned(tree.insert_sorted(newer.sorted_entries()))
}
