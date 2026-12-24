//! Commits whose values the thread that sent them sealed: refused, with
//! nothing written, when a value is sealed under a key its subject's
//! erasure destroyed, whatever else the store holds by then, and only
//! that commit of its group. The data is synthetic.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::{
    CommitId, CommitRequest, MAIN_BRANCH, Provenance, Request, Store, StoreError, SystemClock,
};
use crate::keys::{KeyStorage, Keys};
use crate::log::{Edit, Storage};

#[derive(Default)]
struct Memory(Vec<u8>);

impl Storage for Memory {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.0.truncate(usize::try_from(len).expect("fits"));
        Ok(())
    }
}

/// A key file in memory whose replacement fails once `fails` is set.
struct MemoryKeys {
    bytes: Arc<Mutex<Vec<u8>>>,
    fails: Arc<AtomicBool>,
}

impl KeyStorage for MemoryKeys {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.bytes.lock().expect("not poisoned").clone())
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes
            .lock()
            .expect("not poisoned")
            .extend_from_slice(bytes);
        Ok(())
    }
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.fails.load(Ordering::SeqCst) {
            return Err(io::Error::other("the key file cannot be written"));
        }
        *self.bytes.lock().expect("not poisoned") = bytes.to_vec();
        Ok(())
    }
}

type Sealed = Store<Memory, SystemClock>;

/// A store that encrypts, and a switch that makes its key file fail.
fn store() -> (Sealed, Arc<AtomicBool>) {
    let fails = Arc::new(AtomicBool::new(false));
    let keys: Box<dyn KeyStorage + Send> = Box::new(MemoryKeys {
        bytes: Arc::default(),
        fails: Arc::clone(&fails),
    });
    let store = Store::open_sealed(
        Memory::default(),
        Keys::open(keys).expect("keys"),
        SystemClock,
    )
    .expect("opens");
    (store, fails)
}

fn by() -> Provenance {
    Provenance {
        who: "somebody".to_owned(),
        why: "SET".to_owned(),
        approved_by: None,
    }
}

fn set(key: &str, value: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }
}

/// `value` for `key`, sealed as a serving thread seals it.
fn sealed(store: &Sealed, key: &str, value: &str) -> Edit {
    let sealed = store
        .view()
        .sealed_early(key.as_bytes(), value.as_bytes())
        .expect("the store has sealed for the subject");
    Edit {
        key: key.as_bytes().to_vec(),
        value: Some(sealed),
    }
}

fn sealed_commit(edits: Vec<Edit>) -> Request {
    Request::SealedCommit(CommitRequest {
        branch: MAIN_BRANCH.to_owned(),
        edits,
        provenance: by(),
        once: None,
    })
}

fn write(store: &mut Sealed, requests: Vec<Request>) -> Vec<Result<CommitId, StoreError>> {
    store
        .write_requests(requests, true)
        .expect("the log takes it")
}

fn is_refused_for(answer: &Result<CommitId, StoreError>, key: &str) -> bool {
    matches!(answer, Err(StoreError::SealedBeforeErasure(refused)) if refused == key.as_bytes())
}

fn read(store: &Sealed, key: &str) -> Option<Vec<u8>> {
    store
        .get(MAIN_BRANCH, key.as_bytes())
        .map(|value| value.to_vec())
}

/// Ready to seal for `player/42` and `player/7`, with a value sealed
/// under each subject's key before anything is erased.
fn written_and_sealed(store: &mut Sealed) -> (Edit, Edit) {
    store
        .commit(
            MAIN_BRANCH,
            vec![set("player/42/gems", "95"), set("player/7/gems", "10")],
            by(),
        )
        .expect("commits");
    (
        sealed(store, "player/42/gems", "96"),
        sealed(store, "player/7/gems", "11"),
    )
}

#[test]
fn a_value_sealed_before_an_erasure_on_a_store_that_goes_on_is_refused() {
    let (mut store, _) = store();
    let (stale, _) = written_and_sealed(&mut store);
    store.erase(b"player/42", by()).expect("erases");
    let records = store.log_records();

    let answers = write(&mut store, vec![sealed_commit(vec![stale])]);

    assert!(is_refused_for(&answers[0], "player/42/gems"), "{answers:?}");
    assert_eq!(store.log_records(), records);
}

/// The subject has a key again, and the writing thread its cipher: the
/// value is checked against the new key, not found missing.
#[test]
fn a_value_sealed_before_an_erasure_is_refused_once_the_subject_has_a_new_key() {
    let (mut store, _) = store();
    let (stale, _) = written_and_sealed(&mut store);
    store.erase(b"player/42", by()).expect("erases");
    store
        .commit(MAIN_BRANCH, vec![set("player/42/gems", "1")], by())
        .expect("makes the subject a new key");
    let fresh = sealed(&store, "player/42/gems", "2");

    let answers = write(
        &mut store,
        vec![sealed_commit(vec![stale]), sealed_commit(vec![fresh])],
    );

    assert!(is_refused_for(&answers[0], "player/42/gems"), "{answers:?}");
    assert!(answers[1].is_ok(), "{answers:?}");
    assert_eq!(read(&store, "player/42/gems").as_deref(), Some(&b"2"[..]));
}

#[test]
fn a_refused_commit_leaves_the_others_of_its_group_written() {
    let (mut store, _) = store();
    let (stale, other) = written_and_sealed(&mut store);
    store.erase(b"player/42", by()).expect("erases");
    let plain = Request::Commit(CommitRequest {
        branch: MAIN_BRANCH.to_owned(),
        edits: vec![set("player/9/gems", "3")],
        provenance: by(),
        once: None,
    });

    let answers = write(
        &mut store,
        vec![
            plain,
            sealed_commit(vec![stale]),
            sealed_commit(vec![other]),
        ],
    );

    assert!(answers[0].is_ok(), "{answers:?}");
    assert!(is_refused_for(&answers[1], "player/42/gems"), "{answers:?}");
    assert!(answers[2].is_ok(), "{answers:?}");
    assert_eq!(read(&store, "player/9/gems").as_deref(), Some(&b"3"[..]));
    assert_eq!(read(&store, "player/7/gems").as_deref(), Some(&b"11"[..]));
    assert_eq!(read(&store, "player/42/gems"), None);
}

/// One value of a commit sealed under an erased key, the other under a
/// key its subject still has: the whole commit is refused.
#[test]
fn a_commit_with_one_value_sealed_before_an_erasure_is_refused_whole() {
    let (mut store, _) = store();
    let (stale, other) = written_and_sealed(&mut store);
    store.erase(b"player/42", by()).expect("erases");
    let records = store.log_records();

    let answers = write(&mut store, vec![sealed_commit(vec![other, stale])]);

    assert!(is_refused_for(&answers[0], "player/42/gems"), "{answers:?}");
    assert_eq!(store.log_records(), records);
    assert_eq!(read(&store, "player/7/gems").as_deref(), Some(&b"10"[..]));
}

/// The erasure is logged and the key file cannot be written: the key is
/// out of the ring all the same, and a value sealed under it is refused.
#[test]
fn a_value_sealed_before_an_erasure_whose_key_file_failed_is_refused() {
    let (mut store, fails) = store();
    let (stale, _) = written_and_sealed(&mut store);
    fails.store(true, Ordering::SeqCst);
    let erased = store.erase(b"player/42", by());
    assert!(matches!(erased, Err(StoreError::Keys(_))), "{erased:?}");
    let records = store.log_records();

    let answers = write(&mut store, vec![sealed_commit(vec![stale])]);

    assert!(is_refused_for(&answers[0], "player/42/gems"), "{answers:?}");
    assert_eq!(store.log_records(), records);
}
