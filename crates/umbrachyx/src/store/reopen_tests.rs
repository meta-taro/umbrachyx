//! A store opened again holds exactly what the store that wrote the log
//! held, however many cells wait beside its trees while the log is
//! replayed: every head, every cell, every key's history and every
//! commit with what each of its cells replaced. The data is synthetic.

use std::io;

use super::{CommitRequest, MAIN_BRANCH, Provenance, Store, SystemClock};
use crate::log::{Edit, Engine, Storage};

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

type MemoryStore = Store<Memory, SystemClock>;

const BRANCH: &str = "try";
const LATER_BRANCH: &str = "later";
const HISTORY_KEYS: u64 = 40;
const LATEST_KEYS: u64 = 10;
const ROUNDS: u64 = 300;

/// Xorshift: the same choices every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn keys() -> Vec<String> {
    let history = (0..HISTORY_KEYS).map(|n| format!("h/k:{n:02}"));
    let latest = (0..LATEST_KEYS).map(|n| format!("lt/k:{n:02}"));
    history.chain(latest).collect()
}

fn by(why: &str) -> Provenance {
    Provenance {
        who: "test".to_owned(),
        why: why.to_owned(),
        approved_by: None,
    }
}

fn edits(rng: &mut Rng, keys: &[String]) -> Vec<Edit> {
    (0..1 + rng.below(4))
        .map(|_| {
            let key = keys[rng.below(keys.len() as u64) as usize].clone();
            let value = (rng.below(5) != 0).then(|| rng.below(1_000).to_string().into_bytes());
            Edit {
                key: key.into_bytes(),
                value,
            }
        })
        .collect()
}

/// Commits one at a time and in groups, on `main` and two branches,
/// with removals, merges both ways and a latest-value table.
fn written() -> MemoryStore {
    let keys = keys();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut store = MemoryStore::open(Memory::default(), SystemClock).expect("opens");
    store
        .declare_table(b"lt", Engine::Latest, by("declare"))
        .expect("declares");
    store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
    for round in 0..ROUNDS {
        if round == ROUNDS / 2 {
            store.create_branch(LATER_BRANCH, BRANCH).expect("branches");
        }
        let branches: &[&str] = if round < ROUNDS / 2 {
            &[MAIN_BRANCH, BRANCH]
        } else {
            &[MAIN_BRANCH, BRANCH, LATER_BRANCH]
        };
        let branch = branches[rng.below(branches.len() as u64) as usize];
        match rng.below(10) {
            0 => {
                let requests = (0..1 + rng.below(5))
                    .map(|_| CommitRequest {
                        branch: branch.to_owned(),
                        edits: edits(&mut rng, &keys),
                        provenance: by("group"),
                        once: None,
                    })
                    .collect();
                for result in store.commit_all(requests).expect("writes the group") {
                    result.expect("commits");
                }
            }
            1 => {
                let (into, from) = if rng.below(2) == 0 {
                    (MAIN_BRANCH, BRANCH)
                } else {
                    (BRANCH, MAIN_BRANCH)
                };
                store
                    .merge(into, from, by("merge"))
                    .expect("merges or conflicts");
            }
            _ => {
                let edits = edits(&mut rng, &keys);
                store.commit(branch, edits, by("one")).expect("commits");
            }
        }
    }
    store
}

/// Everything the store holds that a reopening could get wrong, spelled
/// out so two stores can be compared whole.
fn everything(store: &MemoryStore) -> Vec<String> {
    let keys = keys();
    let mut branches: Vec<&str> = store.branches().collect();
    branches.sort_unstable();
    let mut held = Vec::new();
    for branch in branches {
        held.push(format!("{branch} head {:?}", store.head(branch)));
        held.push(format!("{branch} entries {:?}", store.entries(branch)));
        for key in &keys {
            let history = store.history(branch, key.as_bytes());
            held.push(format!("{branch} {key} history {history:?}"));
            let value = store.get(branch, key.as_bytes());
            held.push(format!("{branch} {key} value {value:?}"));
        }
        for info in store.log(branch) {
            held.push(format!("{branch} commit {info:?}"));
        }
    }
    held.push(format!("last time {}", store.last_time()));
    held
}

fn reopened(bytes: &[u8], cells_wait: usize) -> MemoryStore {
    let storage = Memory(bytes.to_vec());
    let (store, _) = MemoryStore::replay_as(storage, SystemClock, None, false, false, cells_wait)
        .expect("opens again");
    store
}

#[test]
fn a_store_opened_again_holds_what_was_written_whatever_waits_beside_its_trees() {
    let mut store = written();
    let expected = everything(&store);
    let bytes = store.storage_mut().0.clone();
    assert!(
        store.log(MAIN_BRANCH).len() > 100,
        "the log is long enough to settle many times"
    );

    for cells_wait in [0, 1, 7, 64, super::CELLS_WAIT_TO_OPEN, usize::MAX] {
        let store = reopened(&bytes, cells_wait);

        assert_eq!(store.cells_waiting(), 0, "every cell is in its tree");
        let held = everything(&store);
        assert_eq!(held.len(), expected.len(), "with {cells_wait} waiting");
        for (held, expected) in held.iter().zip(&expected) {
            assert_eq!(held, expected, "with {cells_wait} waiting");
        }
    }
}
