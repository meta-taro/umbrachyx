//! `once`: the same write sent twice counts once.
//!
//! A writer whose answer was lost, to a timeout or a dropped connection,
//! cannot tell whether its write was made, and sends it again. If it
//! named the write with a `once` of its choosing, a UUID say, the store
//! finds the commit that `once` named the first time and answers with
//! it, writing nothing more. The same `once` from the same writer with
//! another write is refused: it can only be a mistake, and either answer
//! would be wrong for one of the two writes.
//!
//! A `once` belongs to its writer, the `who` of the commit: two writers
//! may choose the same one without meeting. It is in the log with the
//! commit, so the index here is made again whenever the log is replayed:
//! after a restart, on a replica, from a backup. What is kept of a
//! commit is its id and a hash of what was asked, its branch, reason and
//! edits as the log holds them (sealed, if values are encrypted); the
//! hash is not in the log, so no value can be learned from it after its
//! subject is erased.
//!
//! Tables that keep no history take puts, which are not commits and
//! carry no `once`.

use std::collections::HashMap;

use super::group::Group;
use super::{Clock, CommitId, CommitRequest, Expected, Outcome, Request, Store, StoreError};
use crate::log::{Commit, Edit, Storage};

/// The longest `once` taken, in bytes: room for a UUID, or a writer's
/// name for the task and a number, and short enough that a writer's
/// `once`s cost the store little to keep.
pub const MAX_ONCE_LEN: usize = 128;

/// What one writer's `once` named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Named {
    pub(super) id: CommitId,
    pub(super) asked: Asked,
}

/// A hash of what a commit asked for: its branch, reason and edits.
pub(super) type Asked = [u8; 32];

/// Every `once` in the log, by writer.
#[derive(Debug, Default)]
pub(super) struct Onces(HashMap<(String, String), Named>);

impl Onces {
    /// Notes the `once` of a commit applied, if it has one.
    pub(super) fn note(&mut self, commit: &Commit, id: CommitId) {
        let Some(once) = &commit.once else {
            return;
        };
        let asked = asked(&commit.branch, &commit.why, &commit.changes);
        self.0
            .insert((commit.who.clone(), once.clone()), Named { id, asked });
    }

    fn find(&self, who: &str, once: &str) -> Option<Named> {
        // Keys are owned pairs; a lookup by borrowed parts would need a
        // key type of its own, and a `once` is short.
        self.0.get(&(who.to_owned(), once.to_owned())).copied()
    }
}

/// Refuses a `once` that is empty, too long, or holds anything but
/// visible ASCII: it is shown in logs and errors, and sent over the
/// Redis protocol as one word.
pub fn check(once: &str) -> Result<(), StoreError> {
    if once.is_empty() {
        return Err(StoreError::BadOnce("must not be empty"));
    }
    if once.len() > MAX_ONCE_LEN {
        return Err(StoreError::BadOnce("must be at most 128 bytes"));
    }
    if !once.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(StoreError::BadOnce(
            "must be visible ASCII characters, without spaces",
        ));
    }
    Ok(())
}

/// What a commit asked for, hashed: its branch, its reason and its edits,
/// each length-prefixed, so no two different requests hash alike.
fn asked(branch: &str, why: &str, edits: &[Edit]) -> Asked {
    let mut hasher = blake3::Hasher::new();
    let mut field = |bytes: &[u8]| {
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    field(b"umbrachyx once");
    field(branch.as_bytes());
    field(why.as_bytes());
    for edit in edits {
        field(&edit.key);
        field(&[u8::from(edit.value.is_some())]);
        field(edit.value.as_deref().unwrap_or_default());
    }
    *hasher.finalize().as_bytes()
}

/// The commit a request asks for, under any precondition.
fn commit_of(request: &Request) -> Option<&CommitRequest> {
    match request {
        Request::Commit(request) | Request::SealedCommit(request) => Some(request),
        Request::If(_, request) => commit_of(request),
        Request::Put(_) | Request::SealedPut(_) => None,
    }
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// Writes a commit as [`Store::commit`] does, or as
    /// [`Store::commit_if`] does with `expected`. If the request names
    /// itself with a `once` and its writer sent the same write under it
    /// before, nothing is written and the earlier commit's id is
    /// returned, whatever the precondition would say now; if the writer
    /// sent another write under it, the request is refused with
    /// [`StoreError::OnceReused`].
    pub fn commit_request(
        &mut self,
        request: CommitRequest,
        expected: Option<Expected>,
    ) -> Result<CommitId, StoreError> {
        let request = Request::Commit(request);
        let request = match expected {
            None => request,
            Some(expected) => Request::If(expected, Box::new(request)),
        };
        let mut answers = self.write_requests(vec![request], false)?;
        answers.pop().expect("one answer per request")
    }

    /// The commit `who` named with `once`, if any.
    pub fn written_once(&self, who: &str, once: &str) -> Option<CommitId> {
        self.onces.find(who, once).map(|named| named.id)
    }

    /// What a request comes to if its writer sent it before under its
    /// `once`: in the log, earlier in `group`, or under that `once` with
    /// another write. `None` for a request to take as new. Asked before
    /// anything else of the request, its precondition too: the first
    /// time it was sent may be what changed the key.
    pub(super) fn sent_before(&mut self, request: &Request, group: &Group) -> Option<Outcome> {
        let commit = commit_of(request)?;
        let once = commit.once.as_ref()?;
        if let Err(bad) = check(once) {
            return Some(Outcome::Refused(bad));
        }
        let who = commit.provenance.who.as_str();
        let earlier = group
            .once(who, once)
            .map(|(at, asked)| (Outcome::Repeat(at), asked));
        let earlier = earlier.or_else(|| {
            self.onces
                .find(who, once)
                .map(|named| (Outcome::Already(named.id), named.asked))
        });
        let (outcome, asked_before) = earlier?;
        // The edits as the log would hold them: sealed, if values are.
        // A value that cannot be sealed refuses this request alone, not
        // the others of its group.
        let edits = match self.seal(commit.edits.clone()) {
            Ok(edits) => edits,
            Err(error) => return Some(Outcome::Refused(error)),
        };
        if asked(&commit.branch, &commit.provenance.why, &edits) == asked_before {
            return Some(outcome);
        }
        Some(Outcome::Refused(StoreError::OnceReused))
    }
}

/// What a commit taken into a group asked for, to note beside the group
/// under its writer's `once`.
pub(super) fn asked_by(commit: &Commit) -> Asked {
    asked(&commit.branch, &commit.why, &commit.changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_once_is_one_to_128_visible_ascii_characters() {
        let longest = "x".repeat(MAX_ONCE_LEN);
        let too_long = "x".repeat(MAX_ONCE_LEN + 1);

        for good in [
            "a",
            "7d1e2f3a-0b4c-4d5e-8f60-718293a4b5c6",
            "task:7/try#2",
            &longest,
        ] {
            assert!(check(good).is_ok(), "{good:?}");
        }
        for bad in [
            "",
            " ",
            "two words",
            "tab\t",
            "é",
            "\u{7f}",
            too_long.as_str(),
        ] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn requests_that_differ_in_branch_reason_or_edits_hash_apart() {
        let edit = |key: &[u8], value: Option<&[u8]>| Edit {
            key: key.to_vec(),
            value: value.map(<[u8]>::to_vec),
        };
        let base = asked("b", "why", &[edit(b"k", Some(b"v"))]);

        assert_eq!(base, asked("b", "why", &[edit(b"k", Some(b"v"))]));
        assert_ne!(base, asked("c", "why", &[edit(b"k", Some(b"v"))]));
        assert_ne!(base, asked("b", "how", &[edit(b"k", Some(b"v"))]));
        assert_ne!(base, asked("b", "why", &[edit(b"k", Some(b"w"))]));
        assert_ne!(base, asked("b", "why", &[edit(b"k", None)]));
        assert_ne!(base, asked("b", "why", &[edit(b"k", Some(b""))]));
        assert_ne!(base, asked("bw", "hy", &[edit(b"k", Some(b"v"))]));
    }
}
