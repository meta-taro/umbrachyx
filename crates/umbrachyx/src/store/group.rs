//! The requests of one group, taken one by one into the record the
//! group is written as, and the precondition a request may carry.
//!
//! A request with a precondition is made only if a key holds what its
//! writer expects: a value, nothing or anything (see `Holds`). The key
//! is read here, when the request is taken: by the one thread that
//! writes, after every request before it and before any after. The
//! requests before it in the same group are not applied yet, so what
//! they write is remembered beside the group and read first: the
//! comparison is with what the log will hold at that place.

use std::collections::HashMap;

use super::once::{self, Asked};
use super::{
    Clock, CommitId, CommitRequest, Expected, Outcome, Provenance, Request, Store, StoreError,
    new_commit,
};
use crate::log::{Commit, Edit, Storage};
use crate::tree::Bytes;

/// What the requests of a group taken so far come to: one record, once
/// all are taken.
pub(super) struct Group {
    pub(super) commits: Vec<Commit>,
    /// Sealed, in the order taken.
    pub(super) puts: Vec<Edit>,
    /// Whether every request so far is a put that may be answered
    /// before it is on disk.
    pub(super) is_early: bool,
    /// Kept only if a request of the group asks what a key holds.
    ahead: Option<Ahead>,
    /// The `once`s of the commits taken so far, by writer: where each
    /// commit is in `commits`, and what it asked for.
    onces: HashMap<(String, String), (usize, Asked)>,
}

/// What the requests of a group taken so far write to each key, sealed
/// as the store will hold it and not applied yet: `None` for a key they
/// remove.
#[derive(Default)]
struct Ahead {
    on_branches: HashMap<String, HashMap<Vec<u8>, Option<Vec<u8>>>>,
    plain: HashMap<Vec<u8>, Option<Vec<u8>>>,
}

impl Group {
    /// A group nothing was taken into yet. `is_early` if its puts may
    /// be answered before they are on disk, should all of it be such
    /// puts; `has_conditions` if any request asks what a key holds.
    pub(super) fn new(is_early: bool, has_conditions: bool) -> Self {
        Self {
            commits: Vec::new(),
            puts: Vec::new(),
            is_early,
            ahead: has_conditions.then(Ahead::default),
            onces: HashMap::new(),
        }
    }

    /// Where the commit `who` named with `once` is among those taken so
    /// far, and what it asked for.
    pub(super) fn once(&self, who: &str, once: &str) -> Option<(usize, Asked)> {
        self.onces.get(&(who.to_owned(), once.to_owned())).copied()
    }

    /// Takes in a commit, noting its `once` if it has one.
    fn push(&mut self, commit: Commit) {
        if let Some(name) = &commit.once {
            let at = self.commits.len();
            self.onces.insert(
                (commit.who.clone(), name.clone()),
                (at, once::asked_by(&commit)),
            );
        }
        self.commits.push(commit);
    }

    /// Remembers what a request accepted writes: `edits`, sealed, to
    /// `branch` or to tables without history.
    fn note(&mut self, branch: Option<&str>, edits: &[Edit]) {
        let Some(ahead) = &mut self.ahead else {
            return;
        };
        let written = match branch {
            Some(branch) => ahead.on_branches.entry(branch.to_owned()).or_default(),
            None => &mut ahead.plain,
        };
        for edit in edits {
            written.insert(edit.key.clone(), edit.value.clone());
        }
    }

    /// What the requests taken so far leave `key` holding, on `branch`
    /// or in a table without history, if any of them writes it.
    fn written(&self, branch: Option<&str>, key: &[u8]) -> Option<Option<&[u8]>> {
        let ahead = self.ahead.as_ref()?;
        let on_branch = branch.and_then(|branch| ahead.on_branches.get(branch));
        on_branch
            .and_then(|written| written.get(key))
            .or_else(|| ahead.plain.get(key))
            .map(Option::as_deref)
    }
}

/// Adds a commit whose values are sealed to what the group writes.
fn take_commit(request: CommitRequest, time: u64, group: &mut Group) -> Outcome {
    group.is_early = false;
    group.note(Some(&request.branch), &request.edits);
    group.push(new_commit(request, time, None));
    Outcome::Commit
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// As [`Store::commit`], made only if a key holds on `branch` what
    /// the writer expects. Refused with [`StoreError::NotEqual`] and
    /// what the key holds instead; a refusal writes nothing.
    pub fn commit_if(
        &mut self,
        branch: &str,
        edits: Vec<Edit>,
        provenance: Provenance,
        expected: Expected,
    ) -> Result<CommitId, StoreError> {
        let commit = Request::Commit(CommitRequest {
            branch: branch.to_owned(),
            edits,
            provenance,
            once: None,
        });
        self.write_if(expected, commit)
    }

    /// As [`Store::put`], made only if a key of a table that keeps no
    /// history holds what the writer expects. Refused as
    /// [`Store::commit_if`] refuses.
    pub fn put_if(&mut self, edits: Vec<Edit>, expected: Expected) -> Result<(), StoreError> {
        self.write_if(expected, Request::Put(edits)).map(drop)
    }

    fn write_if(&mut self, expected: Expected, request: Request) -> Result<CommitId, StoreError> {
        let request = Request::If(expected, Box::new(request));
        let mut answers = self.write_requests(vec![request], false)?;
        answers.pop().expect("one answer per request")
    }

    /// Takes one request of a group: sealed and added to what the group
    /// writes, or refused on its own.
    pub(super) fn take(
        &mut self,
        request: Request,
        time: u64,
        group: &mut Group,
    ) -> Result<Outcome, StoreError> {
        if let Some(outcome) = self.sent_before(&request, group) {
            return Ok(outcome);
        }
        let refusal = match &request {
            Request::Commit(request) | Request::SealedCommit(request) => self
                .require_branch(&request.branch)
                .and_then(|()| self.refuse_plain(&request.edits)),
            Request::Put(edits) | Request::SealedPut(edits) => self.refuse_not_plain(edits),
            Request::If(expected, request) => self.require_held(expected, request, group),
        };
        if let Err(refusal) = refusal {
            return Ok(Outcome::Refused(refusal));
        }
        match request {
            Request::If(_, request) => {
                // A win is what the other writers' refusals rest on, so
                // it is never answered before it is on disk, whatever
                // the table: a power cut that took it back would leave
                // the key as it was, for a second writer to win too.
                group.is_early = false;
                self.take(*request, time, group)
            }
            Request::Commit(mut request) => {
                request.edits = self.seal(request.edits)?;
                Ok(take_commit(request, time, group))
            }
            Request::SealedCommit(request) => match self.require_sealed_now(&request.edits) {
                Ok(()) => Ok(take_commit(request, time, group)),
                Err(refusal) => Ok(Outcome::Refused(refusal)),
            },
            Request::Put(edits) => {
                group.is_early &= self.may_answer_early(&edits);
                let edits = self.seal(edits)?;
                group.note(None, &edits);
                group.puts.extend(edits);
                Ok(Outcome::Put)
            }
            Request::SealedPut(edits) => {
                group.is_early &= self.may_answer_early(&edits);
                group.note(None, &edits);
                group.puts.extend(edits);
                Ok(Outcome::Put)
            }
        }
    }

    /// Refuses values sealed by the thread that sent them under a key
    /// their subject no longer has: it was erased after they were
    /// sealed. Written as they are, they would be answered as made and
    /// read as erased; sealed again, they would need the values in the
    /// clear, which the request no longer carries.
    fn require_sealed_now(&self, edits: &[Edit]) -> Result<(), StoreError> {
        let Some(sealer) = &self.sealer else {
            return Err(StoreError::NoKeys);
        };
        let stale = edits.iter().find(|edit| {
            edit.value
                .as_deref()
                .is_some_and(|sealed| !sealer.is_sealed_now(&edit.key, sealed))
        });
        match stale {
            Some(edit) => Err(StoreError::SealedBeforeErasure(edit.key.clone())),
            None => Ok(()),
        }
    }

    /// Refuses a request whose writer expected a key to hold what it
    /// does not hold: as the requests of the group before this one
    /// leave it, which is how the log will have them.
    fn require_held(
        &self,
        expected: &Expected,
        request: &Request,
        group: &Group,
    ) -> Result<(), StoreError> {
        let key = expected.key.as_slice();
        let branch = request.branch();
        match branch {
            Some(branch) => self.require_branch(branch)?,
            // Puts name no branch, and a key with history holds a value
            // on each.
            None if self.tables.plain_table_of(key).is_none() => {
                return Err(StoreError::NotPlain(key.to_vec()));
            }
            None => {}
        }
        let held = match (group.written(branch, key), branch) {
            (Some(sealed), _) => self.reveal(key, sealed.map(Bytes::from)),
            (None, Some(branch)) => self.get(branch, key),
            (None, None) => self.reveal(key, self.plain.get(key)),
        };
        if expected.holds.is_met_by(held.as_deref()) {
            return Ok(());
        }
        Err(StoreError::NotEqual {
            key: key.to_vec(),
            held,
        })
    }
}
