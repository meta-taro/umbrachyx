//! `once`: the same write sent twice counts once. A writer whose answer
//! was lost sends its write again with the `once` it chose the first
//! time; the store writes nothing more and answers with the first
//! commit. The same `once` with another write is refused. Each writer
//! has its own `once`s, and the store finds them again after a restart.
//!
//! The data is synthetic: players and their gems.

use std::path::PathBuf;

use umbrachyx::log::{Edit, FileStorage};
use umbrachyx::store::{
    CommitRequest, Committer, Expected, Holds, MAIN_BRANCH, MAX_ONCE_LEN, Provenance, Store,
    StoreError, SystemClock,
};

const BRANCH: &str = "agent/shop";
const WRITER: &str = "agent:shop";
const ONCE: &str = "7d1e2f3a-0b4c-4d5e-8f60-718293a4b5c6";

type FileStore = Store<FileStorage, SystemClock>;

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-once-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn open(&self) -> FileStore {
        let storage = FileStorage::open(&self.0.join("log")).expect("opens file");
        Store::open(storage, SystemClock).expect("opens store")
    }

    /// A store with `BRANCH` made from main.
    fn store(&self) -> FileStore {
        let mut store = self.open();
        store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
        store
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set(key: &str, value: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }
}

fn request(who: &str, value: &str, once: Option<&str>) -> CommitRequest {
    CommitRequest {
        branch: BRANCH.to_owned(),
        edits: vec![set("player/42/gems", value)],
        provenance: Provenance {
            who: who.to_owned(),
            why: "refund for ticket 8812".to_owned(),
            approved_by: None,
        },
        once: once.map(str::to_owned),
    }
}

fn commits_on_branch(store: &FileStore) -> usize {
    store.log(BRANCH).len()
}

#[test]
fn a_resend_with_the_same_once_writes_one_commit_and_answers_its_id() {
    let dir = TempDir::new("resend");
    let mut store = dir.store();

    let first = store
        .commit_request(request(WRITER, "100", Some(ONCE)), None)
        .expect("writes");
    let earlier = store.written_once(WRITER, ONCE);
    let again = store
        .commit_request(request(WRITER, "100", Some(ONCE)), None)
        .expect("answers");

    assert_eq!(again, first);
    assert_eq!(earlier, Some(first));
    assert_eq!(commits_on_branch(&store), 1);
    assert_eq!(store.log(BRANCH)[0].id, first);
}

#[test]
fn a_resend_after_the_store_reopens_answers_the_first_commit() {
    let dir = TempDir::new("reopen");
    let first = {
        let mut store = dir.store();
        store
            .commit_request(request(WRITER, "100", Some(ONCE)), None)
            .expect("writes")
    };

    let mut store = dir.open();
    let earlier = store.written_once(WRITER, ONCE);
    let again = store
        .commit_request(request(WRITER, "100", Some(ONCE)), None)
        .expect("answers");

    assert_eq!(earlier, Some(first));
    assert_eq!(again, first);
    assert_eq!(commits_on_branch(&store), 1);
}

#[test]
fn the_same_once_with_another_write_is_refused_and_writes_nothing() {
    let dir = TempDir::new("reused");
    let mut store = dir.store();
    store
        .commit_request(request(WRITER, "100", Some(ONCE)), None)
        .expect("writes");

    let other_value = store.commit_request(request(WRITER, "999", Some(ONCE)), None);
    let mut other_reason = request(WRITER, "100", Some(ONCE));
    other_reason.provenance.why = "another ticket".to_owned();
    let other_why = store.commit_request(other_reason, None);

    assert!(
        matches!(other_value, Err(StoreError::OnceReused)),
        "{other_value:?}"
    );
    assert!(
        matches!(other_why, Err(StoreError::OnceReused)),
        "{other_why:?}"
    );
    assert_eq!(
        StoreError::OnceReused.to_string(),
        "`once` was already used for a different write"
    );
    assert_eq!(commits_on_branch(&store), 1);
    assert_eq!(
        store.get(BRANCH, b"player/42/gems").as_deref(),
        Some(&b"100"[..])
    );
}

#[test]
fn the_same_once_from_another_writer_is_a_write_of_its_own() {
    let dir = TempDir::new("writers");
    let mut store = dir.store();

    let shop = store
        .commit_request(request(WRITER, "100", Some(ONCE)), None)
        .expect("writes");
    let support = store
        .commit_request(request("agent:support", "100", Some(ONCE)), None)
        .expect("writes");

    assert_ne!(shop, support);
    assert_eq!(commits_on_branch(&store), 2);
}

#[test]
fn writes_without_once_are_each_written() {
    let dir = TempDir::new("without");
    let mut store = dir.store();

    store
        .commit_request(request(WRITER, "100", None), None)
        .expect("writes");
    store
        .commit_request(request(WRITER, "100", None), None)
        .expect("writes");

    assert_eq!(commits_on_branch(&store), 2);
}

#[test]
fn a_resend_inside_one_group_is_written_once_and_both_are_answered_alike() {
    let dir = TempDir::new("group");
    let mut store = dir.store();

    let answers = store
        .commit_all(vec![
            request(WRITER, "100", Some(ONCE)),
            request(WRITER, "100", Some(ONCE)),
            request(WRITER, "999", Some(ONCE)),
        ])
        .expect("writes");

    assert_eq!(answers.len(), 3);
    let first = *answers[0].as_ref().expect("written");
    assert_eq!(answers[1].as_ref().ok(), Some(&first));
    assert!(matches!(answers[2], Err(StoreError::OnceReused)));
    assert_eq!(commits_on_branch(&store), 1);
}

#[test]
fn a_conditional_resend_is_answered_although_its_condition_no_longer_holds() {
    let dir = TempDir::new("conditional");
    let mut store = dir.store();
    let expected = || Expected {
        key: b"player/42/gems".to_vec(),
        holds: Holds::Nothing,
    };

    let first = store
        .commit_request(request(WRITER, "100", Some(ONCE)), Some(expected()))
        .expect("writes");
    let again = store
        .commit_request(request(WRITER, "100", Some(ONCE)), Some(expected()))
        .expect("answers");

    assert_eq!(again, first);
    assert_eq!(commits_on_branch(&store), 1);
}

#[test]
fn the_same_once_sent_to_another_branch_is_another_write_and_refused() {
    let dir = TempDir::new("branch");
    let mut store = dir.store();
    let first = store
        .commit_request(request(WRITER, "100", Some(ONCE)), None)
        .expect("writes");

    let mut moved = request(WRITER, "100", Some(ONCE));
    moved.branch = "nowhere".to_owned();
    let elsewhere = store.commit_request(moved, None);
    let again = store
        .commit_request(request(WRITER, "100", Some(ONCE)), None)
        .expect("answers");

    assert!(
        matches!(elsewhere, Err(StoreError::OnceReused)),
        "{elsewhere:?}"
    );
    assert_eq!(again, first);
}

#[test]
fn a_once_must_be_short_visible_text() {
    let dir = TempDir::new("bounds");
    let mut store = dir.store();
    let too_long = "x".repeat(MAX_ONCE_LEN + 1);
    let longest = "x".repeat(MAX_ONCE_LEN);

    for bad in [
        "",
        "two words",
        "tab\there",
        "line\nbreak",
        "é",
        too_long.as_str(),
    ] {
        let refused = store.commit_request(request(WRITER, "1", Some(bad)), None);
        assert!(
            matches!(refused, Err(StoreError::BadOnce(_))),
            "{bad:?}: {refused:?}"
        );
    }
    store
        .commit_request(request(WRITER, "1", Some(&longest)), None)
        .expect("128 visible characters are taken");

    assert_eq!(commits_on_branch(&store), 1);
}

#[test]
fn a_resend_through_the_committer_is_answered_with_the_first_commit() {
    let dir = TempDir::new("committer");
    let committer = Committer::start(dir.store());
    let writer = committer.writer();

    let first = writer
        .send_request(request(WRITER, "100", Some(ONCE)), None)
        .wait()
        .expect("writes");
    let again = writer
        .send_request(request(WRITER, "100", Some(ONCE)), None)
        .wait()
        .expect("answers");
    let reused = writer
        .send_request(request(WRITER, "999", Some(ONCE)), None)
        .wait();

    assert_eq!(again, first);
    assert!(matches!(reused, Err(StoreError::OnceReused)), "{reused:?}");
    let store = committer.stop();
    assert_eq!(commits_on_branch(&store), 1);
}
