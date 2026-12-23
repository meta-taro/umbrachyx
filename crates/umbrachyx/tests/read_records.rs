//! Reads recorded in the log, at the store and its committer: a read is
//! held until the next record written carries it or it is synced alone,
//! and every read the log holds is kept, after a restart and after a
//! compaction too.
//!
//! The data is synthetic: player gems and support agents.

use std::path::{Path, PathBuf};

use umbrachyx::log::{self, Edit, FileStorage, Read};
use umbrachyx::store::{Committer, MAIN_BRANCH, Provenance, Store, SystemClock};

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
        operation: "GET",
        key: key.as_bytes(),
        listed: None,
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
    let reads = store.reads();
    (0..reads.len())
        .map(|number| {
            let read = reads.get(number).expect("numbered");
            String::from_utf8(read.key.to_vec()).expect("text")
        })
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
    let back = store.reads().get(0).expect("kept");
    assert_eq!(back, read("player/42/gems"));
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
    let reads = store.reads();
    let back: Vec<String> = (0..reads.len())
        .map(|number| reads.get(number).expect("numbered").who.to_owned())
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
