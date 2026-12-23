//! Reads recorded in the log, at the store and its committer: a read is
//! held until the next record written carries it or it is synced alone,
//! and every read the log holds is kept, after a restart and after a
//! compaction too.
//!
//! The data is synthetic: player gems and support agents.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use umbrachyx::log::{self, Edit, Engine, FileStorage, Read};
use umbrachyx::store::{
    Committer, MAIN_BRANCH, MAX_PENDING_READS_LEN, MAX_READ_LEN, Provenance, Store, SystemClock,
};

type FileStore = Store<FileStorage, SystemClock>;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "umbrachyx-read-records-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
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

fn open(path: &Path) -> FileStore {
    Store::open(FileStorage::open(path).expect("opens file"), SystemClock).expect("opens store")
}

fn read(key: &str) -> Read<'_> {
    Read {
        who: "agent:support",
        time: 1_800_000_000_000_000,
        at: "agent/support",
        to: None,
        operation: "GET",
        key: key.as_bytes(),
        listed: None,
        refused: false,
    }
}

fn gems(value: &str) -> Vec<Edit> {
    vec![Edit {
        key: b"player/42/gems".to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }]
}

fn by(who: &str) -> Provenance {
    Provenance {
        who: who.to_owned(),
        why: "test".to_owned(),
        approved_by: None,
    }
}

/// The keys of every read the store keeps, oldest first.
fn kept(store: &FileStore) -> Vec<String> {
    store
        .reads()
        .all()
        .expect("reads back")
        .into_iter()
        .map(|read| String::from_utf8(read.key).expect("text"))
        .collect()
}

#[test]
fn a_read_goes_to_the_log_with_the_next_write_and_is_kept_after_a_restart() {
    let dir = TempDir::new("with-write");
    let mut store = open(&dir.log());
    store.note_read(&read("player/42/gems")).expect("noted");
    let records = store.log_records();

    store
        .commit(MAIN_BRANCH, gems("10"), by("ops"))
        .expect("commits");

    assert_eq!(store.log_records(), records + 1, "one frame for both");
    assert!(!store.has_pending_reads());
    assert_eq!(kept(&store), ["player/42/gems"]);
    drop(store);
    let store = open(&dir.log());
    assert_eq!(kept(&store), ["player/42/gems"]);
    let back = store.reads().get(0).expect("reads back").expect("kept");
    assert_eq!(back.as_read(), read("player/42/gems"));
}

#[test]
fn reads_with_nothing_written_are_synced_alone() {
    let dir = TempDir::new("alone");
    let mut store = open(&dir.log());
    store.note_read(&read("player/1/gems")).expect("noted");
    store.note_read(&read("player/2/gems")).expect("noted");
    assert!(store.has_pending_reads());
    assert!(store.reads().is_empty(), "kept once the log holds them");

    store.sync_reads().expect("syncs");

    assert!(!store.has_pending_reads());
    drop(store);
    let store = open(&dir.log());
    assert_eq!(kept(&store), ["player/1/gems", "player/2/gems"]);
}

#[test]
fn a_read_never_synced_is_not_in_the_log() {
    let dir = TempDir::new("never-synced");
    let mut store = open(&dir.log());
    store
        .commit(MAIN_BRANCH, gems("10"), by("ops"))
        .expect("commits");
    store.note_read(&read("player/42/gems")).expect("noted");

    // Dropped as a crash would leave it: nothing wrote the read.
    drop(store);

    let store = open(&dir.log());
    assert!(store.reads().is_empty());
    assert_eq!(
        store.get(MAIN_BRANCH, b"player/42/gems").as_deref(),
        Some(&b"10"[..])
    );
}

#[test]
fn a_committer_carries_the_reads_noted_with_the_next_group() {
    let dir = TempDir::new("committer");
    let committer = Committer::start(open(&dir.log()));
    let writer = committer.writer();

    assert!(writer.note_read(&read("player/1/gems")).expect("noted"));
    assert!(!writer.note_read(&read("player/2/gems")).expect("noted"));
    assert!(writer.has_pending_reads());
    writer
        .commit(MAIN_BRANCH, gems("10"), by("ops"))
        .expect("commits");
    assert!(!writer.has_pending_reads());
    let records = writer.ask(|store| store.reads().len()).expect("asks");
    assert_eq!(records, 2);
    assert!(writer.note_read(&read("player/3/gems")).expect("noted"));
    writer.sync_reads().expect("syncs");
    assert!(!writer.has_pending_reads());

    let store = committer.stop();
    assert_eq!(
        kept(&store),
        ["player/1/gems", "player/2/gems", "player/3/gems"]
    );
}

/// The thread that writes syncs reads alone only once the oldest waiting
/// has waited its time: while writes carry them, none is ever that old.
#[test]
fn the_oldest_read_waiting_is_the_first_noted_since_a_write_carried_them() {
    let dir = TempDir::new("oldest");
    let committer = Committer::start(open(&dir.log()));
    let writer = committer.writer();
    assert_eq!(writer.oldest_pending_read(), None);
    let before = std::time::Instant::now();

    writer.note_read(&read("player/1/gems")).expect("noted");
    writer.note_read(&read("player/2/gems")).expect("noted");
    let first = writer.oldest_pending_read().expect("one waits");
    writer
        .commit(MAIN_BRANCH, gems("10"), by("ops"))
        .expect("commits");
    let carried = writer.oldest_pending_read();
    writer.note_read(&read("player/3/gems")).expect("noted");
    let next = writer.oldest_pending_read().expect("one waits");

    assert!(first >= before);
    assert_eq!(carried, None, "the write carried them");
    assert!(next >= first);
    drop(committer.stop());
}

#[test]
fn stopping_a_committer_writes_the_reads_it_holds() {
    let dir = TempDir::new("stop");
    let committer = Committer::start(open(&dir.log()));
    committer
        .writer()
        .note_read(&read("player/9/gems"))
        .expect("noted");

    drop(committer.stop());

    assert_eq!(kept(&open(&dir.log())), ["player/9/gems"]);
}

#[test]
fn compaction_keeps_every_read() {
    let dir = TempDir::new("compact");
    let mut store = open(&dir.log());
    store.note_read(&read("player/1/gems")).expect("noted");
    store
        .commit(MAIN_BRANCH, gems("10"), by("ops"))
        .expect("commits");
    store.note_read(&read("player/2/gems")).expect("noted");
    store.sync_reads().expect("syncs");
    drop(store);

    let compacted = log::compact(FileStorage::open(&dir.log()).expect("opens"))
        .expect("compacts")
        .expect("something to compact");

    assert!(compacted.kept >= 2);
    let store = open(&dir.log());
    assert_eq!(kept(&store), ["player/1/gems", "player/2/gems"]);
}

#[test]
fn runs_of_holders_come_back_whoever_read_and_wherever_a_write_cut_them() {
    let dir = TempDir::new("runs");
    let mut store = open(&dir.log());
    let whos = [
        "agent:support",
        "agent:support",
        "agent:billing",
        "agent:support",
    ];
    for (n, who) in whos.iter().enumerate() {
        let key = format!("player/{n}/gems");
        store.note_read(&Read { who, ..read(&key) }).expect("noted");
        if n == 1 {
            store
                .commit(MAIN_BRANCH, gems("10"), by("ops"))
                .expect("commits");
        }
    }
    store.sync_reads().expect("syncs");
    drop(store);

    let store = open(&dir.log());
    let back: Vec<String> = store
        .reads()
        .all()
        .expect("reads back")
        .into_iter()
        .map(|read| read.who)
        .collect();
    assert_eq!(back, whos);
}

/// What `GET`s of 16-byte keys by one holder keep in memory, a read at a
/// time: the decisions entry says it per million.
#[test]
fn a_get_by_the_same_holder_keeps_under_forty_bytes() {
    let dir = TempDir::new("memory");
    let mut store = open(&dir.log());
    for n in 0..1_000 {
        let key = format!("player/{n:05}/gems");
        store.note_read(&read(&key)).expect("noted");
    }
    store.sync_reads().expect("syncs");

    let per_read = store.reads().memory() / 1_000;

    println!("{per_read} bytes a read");
    assert!(per_read < 40, "{per_read} bytes a read");
}

const TOO_LARGE: &str = "the read was not answered: its record would be more than 65536 bytes";

#[test]
fn a_read_whose_record_would_be_too_long_is_refused_in_fixed_words() {
    let dir = TempDir::new("too-long");
    let mut store = open(&dir.log());
    let long = "k".repeat(MAX_READ_LEN);
    let committer_dir = TempDir::new("too-long-committer");
    let committer = Committer::start(open(&committer_dir.log()));

    let refused = store.note_read(&read(&long)).expect_err("refused");
    let by_committer = committer
        .writer()
        .note_read(&read(&long))
        .expect_err("refused");

    assert_eq!(refused.to_string(), TOO_LARGE);
    assert_eq!(by_committer.to_string(), TOO_LARGE);
    assert!(!store.has_pending_reads());
    store
        .note_read(&read("player/1/gems"))
        .expect("a short one is noted");
}

/// A committer whose groups are puts answered before they are on disk
/// writes no record, and leaves the reads it handed the store waiting
/// there: whoever keeps their time is told, and what waits there counts
/// toward what may wait.
fn early(committer: &Committer<FileStorage, SystemClock>, value: &str) {
    committer
        .writer()
        .put(vec![Edit {
            key: b"cache/1".to_vec(),
            value: Some(value.as_bytes().to_vec()),
        }])
        .wait()
        .expect("answered early");
}

fn with_an_early_table(dir: &TempDir) -> Committer<FileStorage, SystemClock> {
    let mut store = open(&dir.log());
    store
        .declare_table(b"cache", Engine::PlainAsync, by("ops"))
        .expect("declares");
    Committer::start(store)
}

#[test]
fn reads_left_waiting_in_the_store_by_any_thread_are_told() {
    let dir = TempDir::new("told");
    let committer = with_an_early_table(&dir);
    let told = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&told);
    committer.writer().when_reads_wait(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });

    committer
        .writer()
        .note_read(&read("player/1/gems"))
        .expect("noted");
    let writer = committer.writer();
    thread::spawn(move || {
        writer
            .put(vec![Edit {
                key: b"cache/1".to_vec(),
                value: Some(b"x".to_vec()),
            }])
            .wait()
            .expect("answered early");
    })
    .join()
    .expect("puts");

    assert_eq!(told.load(Ordering::SeqCst), 1);
    assert!(committer.writer().has_pending_reads());
    assert!(committer.writer().oldest_pending_read().is_some());
    drop(committer.stop());
}

#[test]
fn reads_waiting_in_the_store_count_toward_what_may_wait() {
    let dir = TempDir::new("counted");
    let committer = with_an_early_table(&dir);
    let writer = committer.writer();
    let key = "k".repeat(MAX_READ_LEN - 200);
    let most = MAX_PENDING_READS_LEN / key.len() + 2;

    let refused = (0..most).find(|n| {
        let noted = writer.note_read(&read(&key));
        early(&committer, &n.to_string());
        noted.is_err()
    });

    assert!(
        refused.is_some(),
        "{most} reads of {} bytes were noted",
        key.len()
    );
    drop(committer.stop());
}

/// What the tests below hold in memory: far less than the bound a store
/// holds, so that a few thousand reads pass it many times.
const HELD: usize = 16 * 1024;

fn keys(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("player/{n:05}/gems")).collect()
}

/// Notes `keys` as reads, a hundred to a record.
fn noted(store: &mut FileStore, keys: &[String]) {
    for (n, key) in keys.iter().enumerate() {
        store.note_read(&read(key)).expect("noted");
        if n % 100 == 99 {
            store.sync_reads().expect("syncs");
        }
    }
    store.sync_reads().expect("syncs");
}

#[test]
fn only_the_newest_reads_are_held_and_the_older_are_read_from_the_log() {
    let dir = TempDir::new("bounded");
    let mut store = open(&dir.log());
    store.reads().hold_at_most(HELD);
    let keys = keys(20_000);

    noted(&mut store, &keys);

    let reads = store.reads();
    // At most one record's reads past the bound: the newest is kept.
    assert!(
        reads.memory() <= HELD + 100 * 40,
        "{} bytes",
        reads.memory()
    );
    assert_eq!(kept(&store), keys, "every read, the older from disk");
    let first = reads.get(0).expect("reads back").expect("kept");
    assert_eq!(first.key, keys[0].as_bytes());
    drop(store);
    let store = open(&dir.log());
    store.reads().hold_at_most(HELD);
    assert!(store.reads().memory() <= HELD + 100 * 40);
    assert_eq!(kept(&store), keys, "and after a restart");
}

#[test]
fn reads_kept_in_a_compacted_base_are_read_from_it() {
    let dir = TempDir::new("bounded-base");
    let mut store = open(&dir.log());
    let keys = keys(2_000);
    noted(&mut store, &keys);
    drop(store);
    log::compact(FileStorage::open(&dir.log()).expect("opens"))
        .expect("compacts")
        .expect("something to compact");

    let store = open(&dir.log());
    store.reads().hold_at_most(HELD);

    assert!(store.reads().memory() <= HELD + 100 * 40);
    assert_eq!(kept(&store), keys);
}

/// A walk looks at no more reads than it is given, and says where to go
/// on: a page is bounded whatever the log holds.
#[test]
fn a_walk_over_the_reads_stops_where_it_is_told_and_says_where_to_go_on() {
    let dir = TempDir::new("walk");
    let mut store = open(&dir.log());
    store.reads().hold_at_most(HELD);
    noted(&mut store, &keys(1_000));
    let mut looked = Vec::new();

    let walked = store
        .reads()
        .walk(10, 300, &mut |number, _| {
            looked.push(number);
            true
        })
        .expect("walks");

    assert_eq!(looked, (10..310).collect::<Vec<u64>>());
    assert_eq!(walked.next, Some(310));
}
