//! The time the one thread that writes spends on each commit, as a
//! server's is spent when many clients send `SET`s without waiting for
//! each reply: threads that stand for the serving threads make the
//! commits and send them, and one thread writes whatever is queued, to
//! storage that syncs for free. What is left is the writing thread's own
//! work, which caps how many commits a second the server can make once
//! the disk is fast enough.
//!
//! The commits are of one key of 32 bytes each, drawn from a million
//! written before, to a table that keeps its history; values are
//! encrypted. With `sealed`, the threads that send seal the values
//! where they can, as the server's serving threads do.
//!
//! `cargo run --release --example writer_cost [-- <commits> [plain|sealed [senders [in-flight]]]]`

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use umbrachyx::keys::{KeyStorage, Keys};
use umbrachyx::log::{Edit, Storage};
use umbrachyx::store::{
    CommitRequest, Committer, MAIN_BRANCH, Pending, Provenance, Reader, Store, SystemClock, Writer,
};

/// The allocator the server uses, set up the way the server sets it up,
/// so the cost here is the cost there.
#[path = "../src/bin/umbrachyx/allocator.rs"]
mod allocator;

/// Keys written before, and drawn from.
const KEYS: usize = 1_000_000;
const BRANCH: &str = "bench";

/// A log that keeps nothing: a run appends gigabytes, and the store
/// never reads back what it wrote.
#[derive(Default)]
struct Memory;

impl Storage for Memory {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(Vec::new())
    }
    fn append(&mut self, _bytes: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn truncate(&mut self, _len: u64) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct MemoryKeys(Vec<u8>);

impl KeyStorage for MemoryKeys {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0 = bytes.to_vec();
        Ok(())
    }
}

fn by() -> Provenance {
    Provenance {
        who: "unauthenticated".to_owned(),
        why: "SET".to_owned(),
        approved_by: None,
    }
}

fn key(n: usize) -> Vec<u8> {
    format!("key:{n:012}").into_bytes()
}

const VALUE: &[u8] = b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";

fn filled() -> Store<Memory, SystemClock> {
    let storage: Box<dyn KeyStorage + Send> = Box::new(MemoryKeys::default());
    let mut store =
        Store::open_sealed(Memory, Keys::open(storage).expect("keys"), SystemClock).expect("opens");
    store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
    for chunk in (0..KEYS).collect::<Vec<_>>().chunks(10_000) {
        let requests = chunk
            .iter()
            .map(|&n| CommitRequest {
                branch: BRANCH.to_owned(),
                edits: vec![Edit {
                    key: key(n),
                    value: Some(VALUE.to_vec()),
                }],
                provenance: by(),
                once: None,
            })
            .collect();
        store.commit_all(requests).expect("fills");
    }
    store.settle();
    store
}

/// One commit of one key, as a serving thread makes it from a `SET`.
fn send(writer: &Writer, reader: &Reader, n: usize, sealed: bool) -> Pending {
    let key = key(n);
    if sealed && let Some(value) = reader.view().sealed_early(&key, VALUE) {
        let edit = Edit {
            key,
            value: Some(value),
        };
        return writer.send_sealed(BRANCH, vec![edit], by());
    }
    let edit = Edit {
        key,
        value: Some(VALUE.to_vec()),
    };
    writer.send(BRANCH, vec![edit], by())
}

/// Sends `commits` in rounds of `in_flight`, each round answered before
/// the next is sent, as a pipelining client's are.
fn sender(
    writer: Writer,
    reader: Reader,
    commits: usize,
    in_flight: usize,
    sealed: bool,
    seed: u64,
) {
    let mut x = seed;
    let mut sent = 0;
    let mut pending = Vec::with_capacity(in_flight);
    while sent < commits {
        for _ in 0..in_flight.min(commits - sent) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            pending.push(send(&writer, &reader, x as usize % KEYS, sealed));
            sent += 1;
        }
        for mut commit in pending.drain(..) {
            loop {
                if let Some(answer) = commit.poll() {
                    answer.expect("commits");
                    break;
                }
                std::thread::yield_now();
            }
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let commits: usize = args
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(2_000_000);
    let sealed = args.next().as_deref() == Some("sealed");
    let senders: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(4);
    let in_flight: usize = args.next().and_then(|a| a.parse().ok()).unwrap_or(800);
    let committer = Committer::start(filled());
    let done = Arc::new(AtomicBool::new(false));
    let writing = {
        let writer = committer.writer();
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut busy = Duration::ZERO;
            while !done.load(Ordering::Relaxed) {
                let started = Instant::now();
                writer.write_queued();
                busy += started.elapsed();
                std::thread::yield_now();
            }
            busy
        })
    };
    let started = Instant::now();
    let sending: Vec<_> = (0..senders)
        .map(|at| {
            let (writer, reader) = (committer.writer(), committer.reader());
            let each = commits / senders;
            let seed = 0x9E37_79B9_7F4A_7C15 ^ (at as u64 + 1);
            std::thread::spawn(move || sender(writer, reader, each, in_flight, sealed, seed))
        })
        .collect();
    for thread in sending {
        thread.join().expect("sends");
    }
    let elapsed = started.elapsed();
    done.store(true, Ordering::Relaxed);
    let busy = writing.join().expect("writes");
    let commits = (commits / senders * senders) as u128;
    println!(
        "sealed={sealed} senders={senders} in_flight={in_flight} writer_ns={} wall_ns={}",
        busy.as_nanos() / commits,
        elapsed.as_nanos() / commits,
    );
}
