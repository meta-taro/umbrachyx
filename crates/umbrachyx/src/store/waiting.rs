//! What each branch's waiting change is, kept as commits are applied.
//!
//! A change waiting is a branch's own commits: its line back to the first
//! commit `main` has. Finding them by walking that line costs every commit
//! on it, and a branch an agent writes to all day holds millions. So each
//! branch keeps what a list of changes shows of them (when the first was
//! made, who wrote them, the latest commit it shares with `main`), and a
//! commit adds itself to it.
//!
//! That is kept for the usual shapes only: commits written to the branch,
//! `main` taken in at its head, and the branch's head merged into `main`.
//! After anything else (another branch's line merged in, or `main` taking
//! in commits a branch shares with another) a branch's change is
//! [`Own::Unknown`], and whoever asks walks its line as before. It stays
//! so until `main` takes that branch's head in; then it has no change
//! waiting, and its next commit starts one that is kept again.

use std::collections::HashMap;

use super::{CommitId, CommitInfo, MAIN_BRANCH};

/// What is known of one branch's own commits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Own {
    /// None: the branch's head is in `main`'s history, or it has no commit.
    #[default]
    None,
    Known(Change),
    /// Not kept; walk the line to find out.
    Unknown,
}

/// A branch's own commits, as a list of changes shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Change {
    /// When the oldest was made.
    pub(super) first: u64,
    /// Who wrote them, oldest first, each once.
    pub(super) authors: Vec<String>,
    /// The latest commit the branch shares with `main`.
    pub(super) base: Option<CommitId>,
    /// Whether the branch's line holds commits written on another branch
    /// that are not in `main`: it was made from one. `main` taking those
    /// in, or taking this one in, changes where the other one's own
    /// commits end, which is not kept.
    borrowed: bool,
}

/// Every branch's [`Own`]; a branch not here has none.
#[derive(Debug, Default)]
pub(super) struct Waiting {
    branches: HashMap<String, Own>,
}

impl Waiting {
    pub(super) fn of(&self, branch: &str) -> &Own {
        const NONE: &Own = &Own::None;
        self.branches.get(branch).unwrap_or(NONE)
    }

    /// `name` was made from `from` and starts at its head.
    pub(super) fn branched(&mut self, name: &str, from: &str) {
        let own = match self.of(from).clone() {
            Own::Known(change) => Own::Known(Change {
                borrowed: true,
                ..change
            }),
            other => other,
        };
        self.set(name, own);
    }

    /// `info` was written to its branch, whose head it now is. `main_head`
    /// is `main`'s head, and `heads` every branch's.
    pub(super) fn committed<'a>(
        &mut self,
        info: &CommitInfo,
        main_head: Option<CommitId>,
        heads: impl Iterator<Item = (&'a str, Option<CommitId>)>,
    ) {
        if info.branch == MAIN_BRANCH {
            if let Some(merged) = info.merged {
                self.main_took(merged, heads);
            }
            return;
        }
        // A commit on its own shares with `main` what its parent did: all of
        // the parent's history, for a change's first commit. `main` taken in
        // at its head: what they share is all of `main`.
        let taken_in = match info.merged {
            None => None,
            Some(merged) if Some(merged) == main_head => Some(merged),
            Some(_) => {
                self.set(&info.branch, Own::Unknown);
                return;
            }
        };
        match self.branches.get_mut(&info.branch) {
            Some(Own::Known(change)) => {
                // Written on every commit, so grown where it is.
                if !change.authors.contains(&info.provenance.who) {
                    change.authors.push(info.provenance.who.clone());
                }
                if taken_in.is_some() {
                    change.base = taken_in;
                }
            }
            Some(Own::Unknown) => {}
            Some(Own::None) | None => {
                let base = taken_in.or(info.parent);
                self.set(&info.branch, started(info, base));
            }
        }
    }

    /// `main` merged `merged` in. A branch whose head that is has none of
    /// its own left. Another one's own commits are untouched unless
    /// commits were shared between branches; then which are in `main` now
    /// is not kept.
    fn main_took<'a>(
        &mut self,
        merged: CommitId,
        heads: impl Iterator<Item = (&'a str, Option<CommitId>)>,
    ) {
        let taken: Vec<String> = heads
            .filter(|(_, head)| *head == Some(merged))
            .map(|(name, _)| name.to_owned())
            .collect();
        let shared = |own: &Own| match own {
            Own::None => false,
            Own::Known(change) => change.borrowed,
            Own::Unknown => true,
        };
        let took_shared = taken.is_empty() || taken.iter().any(|name| shared(self.of(name)));
        for name in &taken {
            self.branches.remove(name);
        }
        for own in self.branches.values_mut() {
            if (took_shared || shared(own)) && *own != Own::None {
                *own = Own::Unknown;
            }
        }
    }

    fn set(&mut self, branch: &str, own: Own) {
        if own == Own::None {
            self.branches.remove(branch);
        } else {
            self.branches.insert(branch.to_owned(), own);
        }
    }
}

/// The first commit of a change, sharing `base` with `main`.
fn started(info: &CommitInfo, base: Option<CommitId>) -> Own {
    Own::Known(Change {
        first: info.time,
        authors: vec![info.provenance.who.clone()],
        base,
        borrowed: false,
    })
}

#[cfg(test)]
mod tests;
