//! What can be read of a store's history, whatever its storage and clock.
//!
//! The committer owns its store on its own thread, so a question about the
//! history goes to that thread as a closure over [`Inspect`], and is
//! answered there between groups of commits (see `Writer::ask`). The trait
//! names only reads, so a question cannot write.

use super::{
    Approved, Cell, Clock, CommitId, CommitInfo, Decision, PendingChange, Provenance, Store,
    StoreError, ValueChange, decode_cell,
};
use crate::log::{Engine, Storage};
use crate::tree::Bytes;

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
    /// Stops after `limit` changes, so a key changed many times costs a
    /// page, not its whole history.
    /// A latest-value table keeps no history: its keys have none.
    pub(super) fn history_up_to(&self, branch: &str, key: &[u8], limit: usize) -> Vec<Cell> {
        let mut history = Vec::new();
        if self.is_latest(key) {
            return history;
        }
        let mut cell = self.raw_cell(branch, key);
        while let Some(current) = cell.filter(|_| history.len() < limit) {
            cell = self
                .commits
                .get(&current.changed_by)
                .and_then(|commit| self.replaced(commit, commit.written(key)?))
                .map(|bytes| decode_cell(&bytes));
            history.push(self.revealed(key, current));
        }
        history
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
}
