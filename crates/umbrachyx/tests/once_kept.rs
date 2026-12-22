//! A `once` lives in the log with its commit, so a resend is still
//! answered with the first commit wherever the log goes: into a store
//! whose values are encrypted, through a compaction, through a backup
//! and a restore.
//!
//! The data is synthetic: players and their gems.

use std::path::PathBuf;

use umbrachyx::keys::{FileKeyStorage, KeyStorage, Keys};
use umbrachyx::log::{Edit, FileStorage, compact};
use umbrachyx::store::backup::{DirSource, DirTarget, restore};
use umbrachyx::store::{
    CommitId, CommitRequest, MAIN_BRANCH, Provenance, Store, StoreError, SystemClock,
};

const BRANCH: &str = "agent/shop";
const WRITER: &str = "agent:shop";
const ONCE: &str = "task-8812-refund";

type FileStore = Store<FileStorage, SystemClock>;

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-once-kept-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn open(&self, name: &str) -> FileStore {
        let storage = FileStorage::open(&self.path(name)).expect("opens file");
        Store::open(storage, SystemClock).expect("opens store")
    }

    fn open_sealed(&self) -> FileStore {
        let storage: Box<dyn KeyStorage + Send> = Box::new(FileKeyStorage::new(&self.path("keys")));
        let keys = Keys::open(storage).expect("opens the key file");
        let log = FileStorage::open(&self.path("log")).expect("opens file");
        Store::open_sealed(log, keys, SystemClock).expect("opens store")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request(value: &str) -> CommitRequest {
    CommitRequest {
        branch: BRANCH.to_owned(),
        edits: vec![Edit {
            key: b"player/42/gems".to_vec(),
            value: Some(value.as_bytes().to_vec()),
        }],
        provenance: Provenance {
            who: WRITER.to_owned(),
            why: "refund for ticket 8812".to_owned(),
            approved_by: None,
        },
        once: Some(ONCE.to_owned()),
    }
}

/// Makes the branch and writes the request once.
fn first_write(store: &mut FileStore) -> CommitId {
    store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
    store.commit_request(request("100"), None).expect("writes")
}

/// Sends the request again, and another write under the same `once`.
fn resend(store: &mut FileStore, first: CommitId) {
    let again = store.commit_request(request("100"), None).expect("answers");
    let reused = store.commit_request(request("999"), None);

    assert_eq!(again, first);
    assert!(matches!(reused, Err(StoreError::OnceReused)), "{reused:?}");
    assert_eq!(store.log(BRANCH).len(), 1);
    assert_eq!(
        store.get(BRANCH, b"player/42/gems").as_deref(),
        Some(&b"100"[..])
    );
}

#[test]
fn an_encrypted_store_answers_a_resend_before_and_after_it_reopens() {
    let dir = TempDir::new("sealed");
    let first = {
        let mut store = dir.open_sealed();
        let first = first_write(&mut store);
        resend(&mut store, first);
        first
    };

    resend(&mut dir.open_sealed(), first);
}

#[test]
fn a_compacted_log_answers_a_resend() {
    let dir = TempDir::new("compacted");
    let first = first_write(&mut dir.open("log"));

    let compacted = compact(FileStorage::open(&dir.path("log")).expect("opens file"))
        .expect("compacts")
        .expect("there was something to compact");

    assert!(compacted.kept >= 2, "the branch and the commit are kept");
    resend(&mut dir.open("log"), first);
}

#[test]
fn a_restored_backup_answers_a_resend() {
    let dir = TempDir::new("restored");
    let mut store = dir.open("log");
    let first = first_write(&mut store);
    let mut target = DirTarget::open(&dir.path("backup")).expect("opens the backup");
    store.backup(&mut target).expect("backs up");
    // The backup is locked while it is written to, and on Windows nothing
    // reads it until that ends.
    drop(target);
    drop(store);

    let mut log = FileStorage::open(&dir.path("restored")).expect("opens file");
    restore(&mut DirSource::new(&dir.path("backup")), &mut log, None).expect("restores");
    drop(log);

    resend(&mut dir.open("restored"), first);
}

#[test]
fn a_replica_that_took_the_log_in_answers_a_resend_once_it_writes() {
    let dir = TempDir::new("replica");
    let mut primary = dir.open("primary");
    let first = first_write(&mut primary);
    let mut replica = dir.open("replica");

    let frames = primary.log_after(0, usize::MAX).expect("reads its log");
    replica.replicate(&frames).expect("takes them");

    assert_eq!(replica.written_once(WRITER, ONCE), Some(first));
    drop(replica);
    // Opened to write, as it would be after taking the primary's place.
    resend(&mut dir.open("replica"), first);
}
