//! A group's record written and synced apart from being applied, so
//! that the next group's sync can run while this one is applied.
//!
//! [`Store::write_requests`] takes a group, writes its record, syncs it
//! and applies it, in that order. Here those steps are pulled apart:
//! [`Store::write_requests_unsynced`] takes the group and writes its
//! record, [`Store::confirm_written`] acknowledges it once the sync
//! says it is durable, and [`Store::apply_written`] puts it into the
//! trees and answers it. Whoever writes may take and write the next
//! group between the last two, if [`Store::may_take_before_applied`]
//! says the next group reads nothing the one before it changes.
//!
//! Taking a group reads the store, and a group written and not yet
//! applied has not changed what it reads. Most of what is read is
//! changed by other records only: which branches and tables there
//! are, and the keys values are sealed under. The rest a group can
//! change, and the next one must then wait for it to be applied:
//!
//! - what a key holds, which a write with a precondition compares;
//! - the `once`s written, which a write sent again is looked up in;
//! - the puts to plain-async tables applied before they are written,
//!   which an early put applies at once and the group before must not
//!   then overwrite.
//!
//! The time a group is stamped with is kept as it is taken, so the
//! next is never stamped earlier.

use std::io;

use super::{Clock, CommitId, NO_COMMIT, Outcome, Request, Store, StoreError};
use crate::log::{Record, Storage, SyncElsewhere, Unsynced};

/// What taking a group came to.
// One per group, moved once: boxing it would cost an allocation a group
// to save a copy of a few hundred bytes.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Ahead {
    /// Nothing to sync: each request's answer, in its place.
    Answered(Vec<Result<CommitId, StoreError>>),
    /// A record written and not yet synced.
    Written(Written),
}

/// A group's record, written; see the module.
pub(crate) struct Written {
    record: Record,
    /// How many of its puts were applied when they were answered.
    applied_before: usize,
    outcomes: Vec<Outcome>,
    /// Until the log has acknowledged the record.
    unsynced: Option<Unsynced>,
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// Whether `requests` may be taken while the group before them is
    /// written and not yet applied: none of them reads what that group
    /// may change (see the module).
    pub(crate) fn may_take_before_applied(&self, requests: &[Request]) -> bool {
        !self.has_unsynced_puts() && requests.iter().all(|request| self.reads_no_writes(request))
    }

    fn reads_no_writes(&self, request: &Request) -> bool {
        match request {
            Request::If(..) => false,
            Request::Commit(commit) => commit.once.is_none(),
            Request::Put(edits) | Request::SealedPut(edits) => !self.may_answer_early(edits),
        }
    }

    /// Writes `record` without syncing it.
    pub(super) fn write_unsynced(
        &mut self,
        record: Record,
        applied_before: usize,
        outcomes: Vec<Outcome>,
    ) -> Result<Written, StoreError> {
        match self.log.write_unsynced(&record) {
            Ok(unsynced) => Ok(Written {
                record,
                applied_before,
                outcomes,
                unsynced: Some(unsynced),
            }),
            Err(error) => {
                // The puts it carried were answered, and are now nowhere
                // but in memory.
                self.unsynced.is_lost |= applied_before > 0;
                Err(error.into())
            }
        }
    }

    /// A sync another thread can run for the record last written, if
    /// the log's storage has one.
    pub(crate) fn sync_elsewhere(&self) -> Option<SyncElsewhere> {
        self.log.sync_elsewhere()
    }

    /// Syncs the record last written, on this thread.
    pub(crate) fn sync_here(&mut self) -> io::Result<()> {
        self.log.sync()
    }

    /// Acknowledges `written` if `synced` says it is durable. A failed
    /// sync poisons the log, as a failed append does.
    pub(crate) fn confirm_written(
        &mut self,
        written: &mut Written,
        synced: io::Result<()>,
    ) -> Result<(), StoreError> {
        let Some(unsynced) = written.unsynced.take() else {
            return Ok(());
        };
        if let Err(error) = self.log.confirm(unsynced, synced) {
            self.unsynced.is_lost |= written.applied_before > 0;
            return Err(error.into());
        }
        Ok(())
    }

    /// Applies `written`, which the log has acknowledged, and returns
    /// each request's answer in its place.
    pub(crate) fn apply_written(
        &mut self,
        written: Written,
    ) -> Result<Vec<Result<CommitId, StoreError>>, StoreError> {
        debug_assert!(written.unsynced.is_none(), "applied before it is durable");
        let ids = self.apply_framed(&written.record, written.applied_before)?;
        Ok(answers_of(written.outcomes, &ids))
    }
}

/// Each request's answer: `ids` are the group's commits, in order.
pub(super) fn answers_of(
    outcomes: Vec<Outcome>,
    ids: &[CommitId],
) -> Vec<Result<CommitId, StoreError>> {
    let mut next = ids.iter();
    outcomes
        .into_iter()
        .map(|outcome| match outcome {
            Outcome::Refused(error) => Err(error),
            Outcome::Commit => Ok(*next.next().expect("one id per accepted commit")),
            Outcome::Put => Ok(NO_COMMIT),
            Outcome::Already(id) => Ok(id),
            Outcome::Repeat(at) => Ok(ids[at]),
        })
        .collect()
}
