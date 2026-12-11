//! A write with a precondition: a writer says what a key holds, and its
//! write is made only if the key holds that when the write is applied,
//! in order with every other write. One whose key holds something else
//! is refused, with what the key holds, and nothing is written.
//!
//! The data is synthetic: tasks that agents claim, leases and a cache.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use umbrachyx::keys::{FileKeyStorage, KeyStorage, Keys};
use umbrachyx::log::{Edit, Engine, FileStorage, Storage};
use umbrachyx::store::{
    Committer, Expected, MAIN_BRANCH, Provenance, Store, StoreError, SystemClock, Writer,
};

const BRANCH: &str = "agents";
const WRITERS: usize = 8;
const ROUNDS: usize = 20;

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-write-if-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join("log")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The file, with every sync counted.
struct CountingStorage {
    file: FileStorage,
    syncs: Arc<AtomicUsize>,
}

impl Storage for CountingStorage {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        self.file.read_all()
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.append(bytes)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.syncs.fetch_add(1, Ordering::SeqCst);
        self.file.sync()
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.truncate(len)
    }
}

fn by(who: &str) -> Provenance {
    Provenance {
        who: who.to_owned(),
        why: "test".to_owned(),
        approved_by: None,
    }
}

fn set(key: &str, value: &str) -> Vec<Edit> {
    vec![Edit {
        key: key.as_bytes().to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }]
}

fn holds(key: &str, value: &str) -> Expected {
    Expected {
        key: key.as_bytes().to_vec(),
        value: value.as_bytes().to_vec(),
    }
}

/// `lease` declared plain and `cache` plain-async, and `BRANCH` made
/// from main; `task` keeps its history.
fn prepared<S: Storage>(mut store: Store<S, SystemClock>) -> Store<S, SystemClock> {
    store
        .declare_table(b"lease", Engine::Plain, by("test"))
        .expect("declares");
    store
        .declare_table(b"cache", Engine::PlainAsync, by("test"))
        .expect("declares");
    store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
    store
}

fn open(path: &Path) -> Store<FileStorage, SystemClock> {
    Store::open(FileStorage::open(path).expect("opens file"), SystemClock).expect("opens store")
}

fn value<S: Storage>(store: &Store<S, SystemClock>, key: &str) -> Option<String> {
    store
        .get(BRANCH, key.as_bytes())
        .map(|bytes| String::from_utf8(bytes.to_vec()).expect("utf-8"))
}

/// What a refusal says the key holds, or a panic for any other answer.
fn held_instead<T: std::fmt::Debug>(answer: Result<T, StoreError>) -> Option<String> {
    match answer {
        Err(StoreError::NotEqual { held, .. }) => {
            held.map(|bytes| String::from_utf8(bytes.to_vec()).expect("utf-8"))
        }
        other => panic!("expected a refusal for a key that holds something else, not {other:?}"),
    }
}

/// Commits to a table with history, or puts to one without: whichever
/// `key` takes.
fn write_if(writer: &Writer, key: &str, value: &str, expected: &str) -> Result<(), StoreError> {
    let expected = holds(key, expected);
    if key.starts_with("task/") {
        writer
            .send_if(BRANCH, set(key, value), by(value), expected)
            .wait()
            .map(drop)
    } else {
        writer.put_if(set(key, value), expected).wait()
    }
}

#[test]
fn a_commit_whose_key_holds_what_was_expected_is_written_and_survives_a_restart() {
    let dir = TempDir::new("holds");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    writer
        .commit(BRANCH, set("task/7/owner", "nobody"), by("seed"))
        .expect("commits");

    let written = write_if(&writer, "task/7/owner", "agent-a", "nobody");

    written.expect("the key held what was expected");
    let store = committer.stop();
    assert_eq!(value(&store, "task/7/owner"), Some("agent-a".to_owned()));
    drop(store);
    let reopened = open(&dir.log());
    assert_eq!(value(&reopened, "task/7/owner"), Some("agent-a".to_owned()));
}

#[test]
fn a_commit_whose_key_holds_something_else_is_refused_and_nothing_is_appended() {
    let dir = TempDir::new("differs");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    writer
        .commit(BRANCH, set("task/7/owner", "agent-b"), by("seed"))
        .expect("commits");
    let head = writer.ask(|store| store.head(BRANCH)).expect("asks");

    let refused = write_if(&writer, "task/7/owner", "agent-a", "nobody");

    assert_eq!(held_instead(refused), Some("agent-b".to_owned()));
    let store = committer.stop();
    assert_eq!(store.head(BRANCH), head, "a refused commit is no commit");
    assert_eq!(value(&store, "task/7/owner"), Some("agent-b".to_owned()));
    let records = store.log_records();
    drop(store);
    assert_eq!(open(&dir.log()).log_records(), records);
}

#[test]
fn a_refused_write_appends_no_record() {
    let dir = TempDir::new("no-record");
    let store = prepared(open(&dir.log()));
    let records = store.log_records();
    let committer = Committer::start(store);
    let writer = committer.writer();

    let commit = write_if(&writer, "task/7/owner", "agent-a", "nobody");
    let put = write_if(&writer, "lease/7/holder", "agent-a", "nobody");
    let early = write_if(&writer, "cache/7/summary", "new", "old");

    assert_eq!(held_instead(commit), None, "the key holds nothing");
    assert_eq!(held_instead(put), None);
    assert_eq!(held_instead(early), None);
    assert_eq!(committer.stop().log_records(), records);
}

#[test]
fn a_put_to_a_table_without_history_is_compared_the_same_way() {
    let dir = TempDir::new("plain");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    writer
        .put(set("lease/7/holder", "free"))
        .wait()
        .expect("puts");

    let first = write_if(&writer, "lease/7/holder", "agent-a", "free");
    let second = write_if(&writer, "lease/7/holder", "agent-b", "free");

    first.expect("the lease was free");
    assert_eq!(held_instead(second), Some("agent-a".to_owned()));
    let store = committer.stop();
    assert_eq!(value(&store, "lease/7/holder"), Some("agent-a".to_owned()));
}

#[test]
fn a_put_cannot_be_made_to_depend_on_a_key_with_history() {
    let dir = TempDir::new("mixed");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();

    let refused = writer
        .put_if(
            set("lease/7/holder", "agent-a"),
            holds("task/7/owner", "nobody"),
        )
        .wait();

    assert!(
        matches!(&refused, Err(StoreError::NotPlain(key)) if key == b"task/7/owner"),
        "{refused:?}"
    );
}

/// Sent without waiting, the writes are one group with one sync: each
/// is compared with what the ones before it in the group wrote, which
/// the store has not applied yet.
#[test]
fn writes_sent_together_are_compared_in_the_order_sent() {
    let dir = TempDir::new("together");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    let mut answers = Vec::new();

    answers.push(writer.send(BRANCH, set("task/7/owner", "nobody"), by("seed")));
    for (value, expected) in [
        ("agent-a", "nobody"),
        ("agent-b", "nobody"),
        ("done", "agent-a"),
    ] {
        let expected = holds("task/7/owner", expected);
        answers.push(writer.send_if(BRANCH, set("task/7/owner", value), by(value), expected));
    }
    let mut puts = vec![writer.put(set("lease/7/holder", "free"))];
    for (value, expected) in [
        ("agent-a", "free"),
        ("agent-b", "free"),
        ("free", "agent-a"),
    ] {
        let expected = holds("lease/7/holder", expected);
        puts.push(writer.put_if(set("lease/7/holder", value), expected));
    }
    let commits: Vec<bool> = answers
        .into_iter()
        .map(|answer| answer.wait().is_ok())
        .collect();
    let puts: Vec<bool> = puts.into_iter().map(|put| put.wait().is_ok()).collect();

    assert_eq!(commits, [true, true, false, true]);
    assert_eq!(puts, [true, true, false, true]);
    let store = committer.stop();
    assert_eq!(value(&store, "task/7/owner"), Some("done".to_owned()));
    assert_eq!(value(&store, "lease/7/holder"), Some("free".to_owned()));
}

/// Every writer read the same value and asks for it; whichever write is
/// applied first changes it, so the others are refused.
fn exactly_one_of_many_writers_wins(name: &str, key: &'static str) {
    let dir = TempDir::new(name);
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    let reader = committer.reader();
    for round in 0..ROUNDS {
        let before = format!("round-{round}");
        write_unconditionally(&writer, key, &before);
        let barrier = Arc::new(Barrier::new(WRITERS));
        let handles: Vec<_> = (0..WRITERS)
            .map(|n| {
                let (writer, barrier, before) = (writer.clone(), barrier.clone(), before.clone());
                thread::spawn(move || {
                    barrier.wait();
                    let mine = format!("agent-{n}-{before}");
                    write_if(&writer, key, &mine, &before).map(|()| mine)
                })
            })
            .collect();

        let answers: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("the writer did not panic"))
            .collect();

        let winners: Vec<&String> = answers.iter().filter_map(|a| a.as_ref().ok()).collect();
        assert_eq!(winners.len(), 1, "round {round}: {answers:?}");
        let now = reader
            .view()
            .get(BRANCH, key.as_bytes())
            .map(|bytes| String::from_utf8(bytes.to_vec()).expect("utf-8"));
        assert_eq!(now.as_ref(), Some(winners[0]));
        for answer in answers.into_iter().filter(Result::is_err) {
            assert_eq!(held_instead(answer), now, "a refusal says who won");
        }
    }
}

fn write_unconditionally(writer: &Writer, key: &str, value: &str) {
    if key.starts_with("task/") {
        writer
            .commit(BRANCH, set(key, value), by("seed"))
            .expect("commits");
    } else {
        writer.put(set(key, value)).wait().expect("puts");
    }
}

#[test]
fn of_writers_racing_to_commit_to_one_key_exactly_one_wins() {
    exactly_one_of_many_writers_wins("race-commit", "task/7/owner");
}

#[test]
fn of_writers_racing_to_put_to_one_key_exactly_one_wins() {
    exactly_one_of_many_writers_wins("race-put", "lease/7/holder");
}

#[test]
fn of_writers_racing_to_put_to_one_plain_async_key_exactly_one_wins() {
    exactly_one_of_many_writers_wins("race-early", "cache/7/summary");
}

/// A put to a plain-async table is answered before it is on disk. One
/// with a precondition is not: whoever wins tells the others they lost,
/// so the win must not be something a power cut takes back.
#[test]
fn a_put_with_a_precondition_to_a_plain_async_table_waits_for_the_disk() {
    let dir = TempDir::new("early");
    let syncs = Arc::new(AtomicUsize::new(0));
    let storage = CountingStorage {
        file: FileStorage::open(&dir.log()).expect("opens file"),
        syncs: Arc::clone(&syncs),
    };
    let store = prepared(Store::open(storage, SystemClock).expect("opens store"));
    let committer = Committer::start(store);
    let writer = committer.writer();
    writer
        .put(set("cache/7/summary", "old"))
        .wait()
        .expect("puts");
    let before = syncs.load(Ordering::SeqCst);
    assert!(
        writer.has_unsynced_puts(),
        "the plain put was answered early"
    );

    let written = write_if(&writer, "cache/7/summary", "new", "old");

    written.expect("the key held what was expected");
    assert!(syncs.load(Ordering::SeqCst) > before, "it was synced");
    assert!(!writer.has_unsynced_puts(), "and the put before it with it");
    let store = committer.stop();
    assert_eq!(value(&store, "cache/7/summary"), Some("new".to_owned()));
}

/// With values encrypted, the store holds no value as the writer wrote
/// it; the comparison is with the value opened.
#[test]
fn encrypted_values_are_compared_as_they_were_written() {
    let dir = TempDir::new("sealed");
    let storage: Box<dyn KeyStorage + Send> = Box::new(FileKeyStorage::new(&dir.0.join("keys")));
    let keys = Keys::open(storage).expect("opens the key file");
    let file = FileStorage::open(&dir.log()).expect("opens file");
    let store = prepared(Store::open_sealed(file, keys, SystemClock).expect("opens store"));
    let committer = Committer::start(store);
    let writer = committer.writer();
    write_unconditionally(&writer, "task/7/owner", "nobody");
    write_unconditionally(&writer, "lease/7/holder", "free");

    let commit = write_if(&writer, "task/7/owner", "agent-a", "nobody");
    let put = write_if(&writer, "lease/7/holder", "agent-a", "free");
    let late_commit = write_if(&writer, "task/7/owner", "agent-b", "nobody");
    let late_put = write_if(&writer, "lease/7/holder", "agent-b", "free");

    commit.expect("the task had no owner");
    put.expect("the lease was free");
    assert_eq!(held_instead(late_commit), Some("agent-a".to_owned()));
    assert_eq!(held_instead(late_put), Some("agent-a".to_owned()));
}
