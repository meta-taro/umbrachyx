//! A write with a precondition: a writer says what a key holds, and its
//! write is made only if the key holds that when the write is applied,
//! in order with every other write. One whose key holds something else
//! is refused, with what the key holds, and nothing is written.
//!
//! What a key holds may be a value, nothing (the write creates the key
//! and never overwrites it) or anything (it never creates it).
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
    Committer, Expected, Holds, MAIN_BRANCH, Provenance, Store, StoreError, SystemClock, Writer,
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
        holds: Holds::Value(value.as_bytes().to_vec()),
    }
}

fn holds_nothing(key: &str) -> Expected {
    Expected {
        key: key.as_bytes().to_vec(),
        holds: Holds::Nothing,
    }
}

fn holds_anything(key: &str) -> Expected {
    Expected {
        key: key.as_bytes().to_vec(),
        holds: Holds::Anything,
    }
}

fn remove(key: &str) -> Vec<Edit> {
    vec![Edit {
        key: key.as_bytes().to_vec(),
        value: None,
    }]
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
    write_expecting(writer, set(key, value), holds(key, expected))
}

/// As [`write_if`], for any edits and anything expected of a key.
fn write_expecting(
    writer: &Writer,
    edits: Vec<Edit>,
    expected: Expected,
) -> Result<(), StoreError> {
    if expected.key.starts_with(b"task/") {
        writer
            .send_if(BRANCH, edits, by("agent"), expected)
            .wait()
            .map(drop)
    } else {
        writer.put_if(edits, expected).wait()
    }
}

/// Writes `value` to `key` only if it holds nothing.
fn create(writer: &Writer, key: &str, value: &str) -> Result<(), StoreError> {
    write_expecting(writer, set(key, value), holds_nothing(key))
}

/// Writes `value` to `key` only if it holds a value, whichever.
fn replace(writer: &Writer, key: &str, value: &str) -> Result<(), StoreError> {
    write_expecting(writer, set(key, value), holds_anything(key))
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

/// One key of each kind of table: with history, plain and plain-async.
const KEYS: [&str; 3] = ["task/7/owner", "lease/7/holder", "cache/7/summary"];

#[test]
fn a_write_that_expects_nothing_creates_the_key_and_survives_a_restart() {
    let dir = TempDir::new("create");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();

    for key in KEYS {
        create(&writer, key, "agent-a").expect("the key held nothing");
    }

    drop(committer.stop());
    let reopened = open(&dir.log());
    for key in KEYS {
        assert_eq!(value(&reopened, key), Some("agent-a".to_owned()), "{key}");
    }
}

#[test]
fn a_write_that_expects_nothing_is_refused_by_a_key_that_holds_a_value() {
    let dir = TempDir::new("create-taken");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    // The empty value is a value: the key exists.
    let held = |key: &str| {
        if key.starts_with("lease/") {
            ""
        } else {
            "agent-b"
        }
    };
    for key in KEYS {
        write_unconditionally(&writer, key, held(key));
    }
    // Stopped, so that the put answered before it was on disk is
    // written, and not counted with what the refusals add.
    let store = committer.stop();
    let (head, records) = (store.head(BRANCH), store.log_records());
    let committer = Committer::start(store);
    let writer = committer.writer();

    for key in KEYS {
        let refused = create(&writer, key, "agent-a");

        assert_eq!(held_instead(refused), Some(held(key).to_owned()), "{key}");
    }
    let store = committer.stop();
    assert_eq!(store.head(BRANCH), head, "a refused commit is no commit");
    assert_eq!(store.log_records(), records, "a refusal appends nothing");
    for key in KEYS {
        assert_eq!(value(&store, key), Some(held(key).to_owned()), "{key}");
    }
}

#[test]
fn a_key_that_was_removed_holds_nothing_again() {
    let dir = TempDir::new("create-removed");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    for edits in [set("task/7/owner", "agent-b"), remove("task/7/owner")] {
        writer.commit(BRANCH, edits, by("seed")).expect("commits");
    }
    for edits in [set("lease/7/holder", "agent-b"), remove("lease/7/holder")] {
        writer.put(edits).wait().expect("puts");
    }

    let commit = create(&writer, "task/7/owner", "agent-a");
    let put = create(&writer, "lease/7/holder", "agent-a");

    commit.expect("the key was removed");
    put.expect("the key was removed");
    let store = committer.stop();
    assert_eq!(value(&store, "task/7/owner"), Some("agent-a".to_owned()));
    assert_eq!(value(&store, "lease/7/holder"), Some("agent-a".to_owned()));
}

#[test]
fn a_write_that_expects_anything_replaces_a_value_and_creates_no_key() {
    let dir = TempDir::new("replace");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();

    for key in KEYS {
        let refused = replace(&writer, key, "agent-a");
        write_unconditionally(&writer, key, "agent-b");
        let written = replace(&writer, key, "agent-c");

        assert_eq!(held_instead(refused), None, "{key}: it held nothing");
        written.expect("the key held a value");
    }
    let store = committer.stop();
    for key in KEYS {
        assert_eq!(value(&store, key), Some("agent-c".to_owned()), "{key}");
    }
}

/// Sent without waiting, the writes are one group: a key one of them
/// creates is held for the ones after it, and one it removes is not,
/// though the store has applied neither yet.
#[test]
fn writes_sent_together_see_the_keys_created_and_removed_before_them() {
    let dir = TempDir::new("create-together");
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    let key = "task/7/owner";
    let send = |edits, expected| writer.send_if(BRANCH, edits, by("agent"), expected);

    let commits = vec![
        send(set(key, "late"), holds_anything(key)),
        send(set(key, "agent-a"), holds_nothing(key)),
        send(set(key, "agent-b"), holds_nothing(key)),
        send(set(key, "agent-a, working"), holds_anything(key)),
        writer.send(BRANCH, remove(key), by("agent")),
        send(set(key, "late"), holds_anything(key)),
        send(set(key, "agent-c"), holds_nothing(key)),
    ];
    let key = "lease/7/holder";
    let puts = vec![
        writer.put_if(set(key, "late"), holds_anything(key)),
        writer.put_if(set(key, "agent-a"), holds_nothing(key)),
        writer.put_if(set(key, "agent-b"), holds_nothing(key)),
        writer.put_if(set(key, "agent-a, working"), holds_anything(key)),
        writer.put(remove(key)),
        writer.put_if(set(key, "late"), holds_anything(key)),
        writer.put_if(set(key, "agent-c"), holds_nothing(key)),
    ];
    let commits: Vec<bool> = commits
        .into_iter()
        .map(|answer| answer.wait().is_ok())
        .collect();
    let puts: Vec<bool> = puts.into_iter().map(|put| put.wait().is_ok()).collect();

    let expected = [false, true, false, true, true, false, true];
    assert_eq!(commits, expected);
    assert_eq!(puts, expected);
    let store = committer.stop();
    assert_eq!(value(&store, "task/7/owner"), Some("agent-c".to_owned()));
    assert_eq!(value(&store, "lease/7/holder"), Some("agent-c".to_owned()));
}

/// Every writer found the key holding nothing and tries to create it;
/// whichever write is applied first does, so the others are refused.
fn exactly_one_of_many_creators_wins(name: &str, table: &str) {
    let dir = TempDir::new(name);
    let committer = Committer::start(prepared(open(&dir.log())));
    let writer = committer.writer();
    let reader = committer.reader();
    for round in 0..ROUNDS {
        let key = format!("{table}/{round}/owner");
        let barrier = Arc::new(Barrier::new(WRITERS));
        let handles: Vec<_> = (0..WRITERS)
            .map(|n| {
                let (writer, barrier, key) = (writer.clone(), barrier.clone(), key.clone());
                thread::spawn(move || {
                    barrier.wait();
                    let mine = format!("agent-{n}");
                    create(&writer, &key, &mine).map(|()| mine)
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

#[test]
fn of_writers_racing_to_create_one_key_with_history_exactly_one_wins() {
    exactly_one_of_many_creators_wins("create-race-commit", "task");
}

#[test]
fn of_writers_racing_to_create_one_plain_key_exactly_one_wins() {
    exactly_one_of_many_creators_wins("create-race-put", "lease");
}

#[test]
fn of_writers_racing_to_create_one_plain_async_key_exactly_one_wins() {
    exactly_one_of_many_creators_wins("create-race-early", "cache");
}

/// As for a value expected: the writer told it created the key must not
/// find after a power cut that another may create it too.
#[test]
fn a_key_created_in_a_plain_async_table_waits_for_the_disk() {
    let dir = TempDir::new("create-early");
    let syncs = Arc::new(AtomicUsize::new(0));
    let storage = CountingStorage {
        file: FileStorage::open(&dir.log()).expect("opens file"),
        syncs: Arc::clone(&syncs),
    };
    let store = prepared(Store::open(storage, SystemClock).expect("opens store"));
    let committer = Committer::start(store);
    let writer = committer.writer();
    let before = syncs.load(Ordering::SeqCst);

    let created = create(&writer, "cache/7/summary", "new");

    created.expect("the key held nothing");
    assert!(syncs.load(Ordering::SeqCst) > before, "it was synced");
    assert!(!writer.has_unsynced_puts());
}

/// With values encrypted, a key holds nothing if nothing was written to
/// it, and a value otherwise, whatever the store holds it as.
#[test]
fn encrypted_values_are_found_held_or_not() {
    let dir = TempDir::new("create-sealed");
    let storage: Box<dyn KeyStorage + Send> = Box::new(FileKeyStorage::new(&dir.0.join("keys")));
    let keys = Keys::open(storage).expect("opens the key file");
    let file = FileStorage::open(&dir.log()).expect("opens file");
    let store = prepared(Store::open_sealed(file, keys, SystemClock).expect("opens store"));
    let committer = Committer::start(store);
    let writer = committer.writer();

    for key in ["task/7/owner", "lease/7/holder"] {
        let created = create(&writer, key, "agent-a");
        let late = create(&writer, key, "agent-b");
        let replaced = replace(&writer, key, "agent-c");

        created.expect("the key held nothing");
        assert_eq!(held_instead(late), Some("agent-a".to_owned()), "{key}");
        replaced.expect("the key held a value");
    }
}

/// What was erased cannot be read again, so the key reads as holding
/// nothing, and that is what a writer is held to.
#[test]
fn a_key_whose_value_was_erased_holds_nothing() {
    let dir = TempDir::new("create-erased");
    let storage: Box<dyn KeyStorage + Send> = Box::new(FileKeyStorage::new(&dir.0.join("keys")));
    let keys = Keys::open(storage).expect("opens the key file");
    let file = FileStorage::open(&dir.log()).expect("opens file");
    let mut store = prepared(Store::open_sealed(file, keys, SystemClock).expect("opens store"));
    store
        .commit(BRANCH, set("task/7/owner", "agent-b"), by("seed"))
        .expect("commits");
    store.erase(b"task/7", by("test")).expect("erases");
    let committer = Committer::start(store);
    let writer = committer.writer();

    let replaced = replace(&writer, "task/7/owner", "agent-a");
    let created = create(&writer, "task/7/owner", "agent-a");

    assert_eq!(held_instead(replaced), None);
    created.expect("the key reads as holding nothing");
    let store = committer.stop();
    assert_eq!(value(&store, "task/7/owner"), Some("agent-a".to_owned()));
}
