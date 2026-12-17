//! The cells commits write go into the trees once the writes stop: none
//! is left beside a tree on a store at rest, whichever way the commits
//! were written.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::{Committer, Writer};
use crate::log::{Edit, Storage};
use crate::store::{MAIN_BRANCH, Provenance, Store, SystemClock};

const WRITERS: usize = 8;
/// Enough that the thread for the trees is at work while more cells
/// are written, many times over.
const COMMITS_PER_WRITER: usize = 1_500;
/// Far longer than a few thousand cells take to enter a tree.
const AT_REST_WITHIN: Duration = Duration::from_secs(5);

/// A log in memory, synced for nothing.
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

fn committer() -> Committer<Memory, SystemClock> {
    Committer::start(Store::open(Memory::default(), SystemClock).expect("opens"))
}

fn set(writer: usize, n: usize) -> Vec<Edit> {
    vec![Edit {
        key: format!("w{writer}/{n:05}").into_bytes(),
        value: Some(n.to_string().into_bytes()),
    }]
}

fn by(writer: usize) -> Provenance {
    Provenance {
        who: format!("writer {writer}"),
        why: "at rest".to_owned(),
        approved_by: None,
    }
}

/// Whether no cell is beside a tree within `AT_REST_WITHIN`. Nothing is
/// written meanwhile, so only the thread for the trees can get there.
fn comes_to_rest(writer: &Writer) -> bool {
    let since = Instant::now();
    while since.elapsed() < AT_REST_WITHIN {
        if !writer.engine.has_cells_beside_the_trees() {
            return true;
        }
        thread::sleep(Duration::from_millis(1));
    }
    false
}

#[test]
fn no_cell_stays_beside_the_tree_once_every_writer_is_answered() {
    let committer = committer();
    let writers: Vec<_> = (0..WRITERS)
        .map(|w| {
            let writer = committer.writer();
            thread::spawn(move || {
                for n in 0..COMMITS_PER_WRITER {
                    writer
                        .commit(MAIN_BRANCH, set(w, n), by(w))
                        .expect("commits");
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("writes");
    }

    assert!(comes_to_rest(&committer.writer()));
}

/// As the server writes: threads queue commits and go on, and one thread
/// kept for it writes the queue and answers them.
#[test]
fn no_cell_stays_beside_the_tree_when_one_thread_writes_what_others_queue() {
    let committer = committer();
    let is_sending = Arc::new(AtomicBool::new(true));
    let writing = {
        let writer = committer.writer();
        let is_sending = Arc::clone(&is_sending);
        thread::spawn(move || {
            while is_sending.load(Ordering::Acquire) {
                writer.write_queued();
                thread::yield_now();
            }
            writer.write_queued();
        })
    };
    let senders: Vec<_> = (0..WRITERS)
        .map(|w| {
            let writer = committer.writer();
            thread::spawn(move || {
                (0..COMMITS_PER_WRITER)
                    .map(|n| writer.send(MAIN_BRANCH, set(w, n), by(w)))
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let sent: Vec<_> = senders
        .into_iter()
        .flat_map(|sender| sender.join().expect("sends"))
        .collect();
    is_sending.store(false, Ordering::Release);
    writing.join().expect("writes");

    for mut pending in sent {
        assert!(matches!(pending.poll(), Some(Ok(_))), "answered unwaited");
    }
    assert!(comes_to_rest(&committer.writer()));
}

/// A commit sent and never waited for is written by the next writer or
/// question, and the cells beside the tree go in after it at the latest.
#[test]
fn cells_go_in_once_a_commit_never_waited_for_is_written() {
    let committer = committer();
    let writer = committer.writer();
    for n in 0..COMMITS_PER_WRITER {
        writer
            .commit(MAIN_BRANCH, set(0, n), by(0))
            .expect("commits");
    }
    let never_waited = writer.send(MAIN_BRANCH, set(1, 0), by(1));

    let keys = writer
        .ask(|store| store.cells(MAIN_BRANCH, None, usize::MAX).len())
        .expect("answered");

    assert_eq!(keys, COMMITS_PER_WRITER + 1, "the question wrote it first");
    assert!(comes_to_rest(&writer));
    drop(never_waited);
}

/// The thread that writes the queue tells whoever waits after each group,
/// once that group is answered, and not when it wrote nothing.
#[test]
fn whoever_writes_the_queue_is_told_after_each_group_it_answered() {
    let committer = committer();
    let writer = committer.writer();
    let mut pending = writer.send(MAIN_BRANCH, set(0, 0), by(0));
    let mut answered_when_told = Vec::new();
    writer.write_queued_then(&mut || answered_when_told.push(pending.poll().is_some()));
    assert_eq!(answered_when_told, [true]);

    let mut times_told = 0;
    writer.write_queued_then(&mut || times_told += 1);
    assert_eq!(times_told, 0);
}
