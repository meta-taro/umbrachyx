//! What can be read of a store's history, whatever its storage and clock.
//!
//! The committer owns its store on its own thread, so a question about the
//! history goes to that thread as a closure over [`Inspect`], and is
//! answered there between groups of commits (see `Writer::ask`). The trait
//! names only reads, so a question cannot write.

use super::{
    Approved, Cell, Clock, CommitId, CommitInfo, Decision, KeptReads, PendingChange, Provenance,
    Store, StoreError, ValueChange, decode_cell,
};
use crate::log::{Engine, Storage};
use crate::tree::Bytes;

/// A walk over the cells of a branch for a reader held to some keys
/// ([`Store::cells_within`]).
pub struct Walk<'a> {
    pub branch: &'a str,
    /// Every key the reader may be shown starts with this, so the walk
    /// starts at the first such key and ends at the last.
    pub prefix: &'a [u8],
    /// The key to go on after, as [`Store::cells`] takes it.
    pub after: Option<&'a [u8]>,
    /// Which keys under the prefix are the reader's. The others are
    /// passed over.
    pub admits: &'a dyn Fn(&[u8]) -> bool,
    /// The most cells returned, and the most entries read to find them:
    /// the walk runs where commits are written, which wait for it.
    pub limit: usize,
    pub examine: usize,
}

/// The reads of [`Store`] that do not depend on its storage or clock.
pub trait Inspect {
    /// [`Store::keeps_history`]. Whoever answers about the past asks
    /// this first: a store that keeps none would answer that nothing
    /// happened.
    fn keeps_history(&self) -> bool;
    fn branches(&self) -> Vec<&str>;
    fn head(&self, branch: &str) -> Option<CommitId>;
    fn commit_info(&self, id: &CommitId) -> Option<&CommitInfo>;
    /// The newest `limit` commits of [`Store::log`].
    fn log(&self, branch: &str, limit: usize) -> Vec<&CommitInfo>;
    fn resolve(&self, name: &str) -> Result<CommitId, StoreError>;
    /// The newest `limit` changes of [`Store::history`].
    fn history(&self, branch: &str, key: &[u8], limit: usize) -> Vec<Cell>;
    /// `None` stands for no commit at all: a branch nothing was written to.
    fn diff(
        &self,
        from: Option<&CommitId>,
        to: Option<&CommitId>,
    ) -> Result<Vec<ValueChange>, StoreError>;
    fn cells(&self, branch: &str, after: Option<&[u8]>, limit: usize) -> Vec<(Bytes, Cell)>;
    /// [`Store::cells_within`].
    fn cells_within(&self, walk: &Walk<'_>) -> (Vec<(Bytes, Cell)>, Option<Bytes>);
    /// Every declared table and its engine ([`Store::tables`]).
    fn tables(&self) -> Vec<(Vec<u8>, Engine)>;
    /// [`Store::table_without_history_of`].
    fn table_without_history_of<'k>(&self, key: &'k [u8]) -> Option<&'k [u8]>;
    /// [`Store::tables_without_history`].
    fn tables_without_history(&self) -> Vec<Vec<u8>>;
    /// [`Store::omitted_tables`].
    fn omitted_tables(&self, from: Option<&CommitId>, to: Option<&CommitId>) -> Vec<Vec<u8>>;
    /// [`Store::pending`].
    fn pending(&self) -> Result<Vec<PendingChange>, StoreError>;
    /// [`Store::change_keys`].
    fn change_keys(&self, branch: &str, head: &CommitId) -> Result<Vec<Bytes>, StoreError>;
    /// [`Store::decisions`].
    fn decisions(&self, limit: usize) -> Vec<Decision>;
    /// [`Store::reads`].
    fn reads(&self) -> &KeptReads;
}

/// What a person decides about a change waiting ([`Store::approve`],
/// [`Store::reject`]). Kept apart from [`Inspect`] so a question cannot
/// write; it goes to the committer as a decision instead (see
/// `Writer::decide`).
pub trait Review {
    fn approve(
        &mut self,
        branch: &str,
        head: &CommitId,
        provenance: Provenance,
    ) -> Result<Approved, StoreError>;
    fn reject(
        &mut self,
        branch: &str,
        head: &CommitId,
        provenance: Provenance,
    ) -> Result<(), StoreError>;
}

impl<S: Storage, C: Clock> Review for Store<S, C> {
    fn approve(
        &mut self,
        branch: &str,
        head: &CommitId,
        provenance: Provenance,
    ) -> Result<Approved, StoreError> {
        Store::approve(self, branch, head, provenance)
    }

    fn reject(
        &mut self,
        branch: &str,
        head: &CommitId,
        provenance: Provenance,
    ) -> Result<(), StoreError> {
        Store::reject(self, branch, head, provenance)
    }
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// The cells of `branch` in key order, starting after `after`, at most
    /// `limit` of them. A removed key is left out; an erased one is kept,
    /// marked so. A page costs its own cells and one path down the tree.
    /// Keys of latest-value tables, which keep no history, are not here.
    pub fn cells(&self, branch: &str, after: Option<&[u8]>, limit: usize) -> Vec<(Bytes, Cell)> {
        let Some(head) = self.branches.get(branch) else {
            return Vec::new();
        };
        let tree = head.tree();
        let entries = match after {
            Some(after) => tree.iter_after(after),
            None => tree.iter(),
        };
        entries
            .map(|(key, bytes)| (key, decode_cell(bytes)))
            .filter(|(_, cell)| cell.value.is_some())
            .take(limit)
            .map(|(key, cell)| (key.clone(), self.revealed(key, cell)))
            .collect()
    }
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// As [`Store::cells`], for a reader held to some keys: the cells
    /// whose keys start with the walk's prefix and that it admits, in key
    /// order. With them, the key to go on after if the walk stopped
    /// before the keys under the prefix ended, because it had its fill of
    /// cells or of entries read; `None` once none is left. Reaching the
    /// prefix costs one path down the tree, not the keys before it.
    pub fn cells_within(&self, walk: &Walk<'_>) -> (Vec<(Bytes, Cell)>, Option<Bytes>) {
        let mut cells = Vec::new();
        let Some(head) = self.branches.get(walk.branch) else {
            return (cells, None);
        };
        let tree = head.tree();
        let kept = |key: &Bytes, bytes: &[u8]| {
            let cell = decode_cell(bytes);
            ((walk.admits)(key) && cell.value.is_some())
                .then(|| (key.clone(), self.revealed(key, cell)))
        };
        // Where the walk starts, as the key before it. A key that is the
        // prefix itself comes first and `iter_after` would pass it.
        let start = match walk.after.filter(|after| *after >= walk.prefix) {
            Some(after) => Bytes::from(after),
            None => {
                let prefix = Bytes::from(walk.prefix);
                cells.extend(tree.get(&prefix).and_then(|bytes| kept(&prefix, bytes)));
                prefix
            }
        };
        let mut last = &start;
        for (read, (key, bytes)) in tree.iter_after(&start).enumerate() {
            if !key.starts_with(walk.prefix) {
                return (cells, None);
            }
            if cells.len() >= walk.limit || read >= walk.examine {
                return (cells, Some(last.clone()));
            }
            cells.extend(kept(key, bytes));
            last = key;
        }
        (cells, None)
    }
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// Stops after `limit` changes, so a key changed many times costs a
    /// page, not its whole history.
    /// A latest-value table keeps no history: its keys have none.
    pub(super) fn history_up_to(&self, branch: &str, key: &[u8], limit: usize) -> Vec<Cell> {
        if self.is_latest(key) {
            return Vec::new();
        }
        self.changes_from(key, self.raw_cell(branch, key), limit)
    }

    /// The changes to `key` that `branch` can see, newest first, at most
    /// `limit` of them: from the newest, or from the one before the
    /// change the commit `after` made. `None` when `after` made no change
    /// to `key` that `branch` can see, so naming a commit of another
    /// branch reads nothing of it.
    ///
    /// Going on from `after` walks the key's changes down from the
    /// branch's newest to find it: that walk, not the caller's word, is
    /// what says the commit is on this branch. Commits are only ever
    /// added, so the changes older than `after` stay the same however
    /// many are written meanwhile.
    pub fn history_page(
        &self,
        branch: &str,
        key: &[u8],
        after: Option<&CommitId>,
        limit: usize,
    ) -> Option<Vec<Cell>> {
        let Some(after) = after else {
            return Some(self.history_up_to(branch, key, limit));
        };
        let wanted = self.commits.get(after)?;
        if self.is_latest(key) {
            return None;
        }
        let mut cell = self.raw_cell(branch, key);
        loop {
            let current = cell?;
            // Each older change was made by an earlier commit of the
            // line, so one from before `after` means it is not here.
            if self.commits.get(&current.changed_by)?.depth < wanted.depth {
                return None;
            }
            cell = self.replaced_by(key, &current);
            if current.changed_by == *after {
                return Some(self.changes_from(key, cell, limit));
            }
        }
    }

    /// `first` and the changes to `key` before it, at most `limit`.
    fn changes_from(&self, key: &[u8], first: Option<Cell>, limit: usize) -> Vec<Cell> {
        let mut history = Vec::new();
        let mut cell = first;
        while let Some(current) = cell.filter(|_| history.len() < limit) {
            cell = self.replaced_by(key, &current);
            history.push(self.revealed(key, current));
        }
        history
    }

    /// The cell of `key` that `cell` replaced, as stored.
    fn replaced_by(&self, key: &[u8], cell: &Cell) -> Option<Cell> {
        self.commits
            .get(&cell.changed_by)
            .and_then(|commit| self.replaced(commit, commit.written(key)?))
            .map(|bytes| decode_cell(&bytes))
    }

    /// Whether `earlier` is `later` or a commit `later` was built on:
    /// reached from it through first parents, as a branch's own line
    /// goes. Costs the commits between the two.
    pub fn is_on_line_of(&self, earlier: &CommitId, later: &CommitId) -> bool {
        let (Some(start), Some(mut info)) = (self.commits.get(earlier), self.commits.get(later))
        else {
            return false;
        };
        let Some(between) = info.depth.checked_sub(start.depth) else {
            return false;
        };
        for _ in 0..between {
            match info.parent.and_then(|parent| self.commits.get(&parent)) {
                Some(parent) => info = parent,
                None => return false,
            }
        }
        info.id == start.id
    }

    /// Stops after `limit` commits, so a long branch costs a page.
    pub(super) fn log_up_to(&self, branch: &str, limit: usize) -> Vec<&CommitInfo> {
        let mut commits = Vec::new();
        let mut next = self.head(branch);
        while let Some(info) = next.and_then(|id| self.commits.get(&id)) {
            if commits.len() == limit {
                break;
            }
            commits.push(info.as_ref());
            next = info.parent;
        }
        commits
    }
}

impl<S: Storage, C: Clock> Inspect for Store<S, C> {
    fn keeps_history(&self) -> bool {
        Store::keeps_history(self)
    }

    fn branches(&self) -> Vec<&str> {
        Store::branches(self).collect()
    }

    fn head(&self, branch: &str) -> Option<CommitId> {
        Store::head(self, branch)
    }

    fn commit_info(&self, id: &CommitId) -> Option<&CommitInfo> {
        Store::commit_info(self, id)
    }

    fn log(&self, branch: &str, limit: usize) -> Vec<&CommitInfo> {
        self.log_up_to(branch, limit)
    }

    fn resolve(&self, name: &str) -> Result<CommitId, StoreError> {
        Store::resolve(self, name)
    }

    fn history(&self, branch: &str, key: &[u8], limit: usize) -> Vec<Cell> {
        self.history_up_to(branch, key, limit)
    }

    fn diff(
        &self,
        from: Option<&CommitId>,
        to: Option<&CommitId>,
    ) -> Result<Vec<ValueChange>, StoreError> {
        Store::diff(self, from, to)
    }

    fn cells(&self, branch: &str, after: Option<&[u8]>, limit: usize) -> Vec<(Bytes, Cell)> {
        Store::cells(self, branch, after, limit)
    }

    fn cells_within(&self, walk: &Walk<'_>) -> (Vec<(Bytes, Cell)>, Option<Bytes>) {
        Store::cells_within(self, walk)
    }

    fn tables(&self) -> Vec<(Vec<u8>, Engine)> {
        Store::tables(self)
            .iter()
            .map(|(name, engine)| (name.clone(), *engine))
            .collect()
    }

    fn table_without_history_of<'k>(&self, key: &'k [u8]) -> Option<&'k [u8]> {
        Store::table_without_history_of(self, key)
    }

    fn tables_without_history(&self) -> Vec<Vec<u8>> {
        Store::tables_without_history(self)
    }

    fn omitted_tables(&self, from: Option<&CommitId>, to: Option<&CommitId>) -> Vec<Vec<u8>> {
        Store::omitted_tables(self, from, to)
    }

    fn pending(&self) -> Result<Vec<PendingChange>, StoreError> {
        Store::pending(self)
    }

    fn change_keys(&self, branch: &str, head: &CommitId) -> Result<Vec<Bytes>, StoreError> {
        Store::change_keys(self, branch, head)
    }

    fn decisions(&self, limit: usize) -> Vec<Decision> {
        Store::decisions(self, limit).into_iter().cloned().collect()
    }

    fn reads(&self) -> &KeptReads {
        Store::reads(self)
    }
}
