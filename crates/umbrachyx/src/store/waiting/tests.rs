//! The changes kept as commits come in are the changes found by walking
//! each branch's line, whatever the branches did, and after the log is
//! read again.

use std::io;
use std::sync::{Arc, Mutex};

use super::Own;
use crate::log::{Edit, Engine, Storage};
use crate::store::{MAIN_BRANCH, Provenance, Store, SystemClock};

const SEEDS: u64 = 200;
const STEPS: usize = 80;
const AUTHORS: [&str; 3] = ["ada", "bo", "cy"];

/// A log in memory, kept when the store is dropped so it can be read again.
#[derive(Clone, Default)]
struct Memory(Arc<Mutex<Vec<u8>>>);

impl Storage for Memory {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.0.lock().expect("not poisoned").clone())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0
            .lock()
            .expect("not poisoned")
            .extend_from_slice(bytes);
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        let len = usize::try_from(len).expect("fits");
        self.0.lock().expect("not poisoned").truncate(len);
        Ok(())
    }
}

type MemoryStore = Store<Memory, SystemClock>;

/// xorshift: the same steps for the same seed.
struct Steps(u64);

impl Steps {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).expect("fits")
    }

    fn pick<'a>(&mut self, names: &'a [String]) -> &'a str {
        &names[self.below(names.len())]
    }
}

fn by(who: &str) -> Provenance {
    Provenance {
        who: who.to_owned(),
        why: format!("written by {who}"),
        approved_by: None,
    }
}

fn opened(storage: &Memory) -> MemoryStore {
    Store::open(storage.clone(), SystemClock).expect("opens")
}

fn branches(store: &MemoryStore) -> Vec<String> {
    store.branches().map(str::to_owned).collect()
}

fn others(store: &MemoryStore) -> Vec<String> {
    store
        .branches()
        .filter(|name| *name != MAIN_BRANCH)
        .map(str::to_owned)
        .collect()
}

/// One write, merge, approval or rejection, chosen by `steps`. What each
/// returns is not looked at: a merge that conflicts, or nothing to
/// approve, is one more shape for the branches to be in.
fn step(store: &mut MemoryStore, steps: &mut Steps, made: &mut usize) {
    let who = AUTHORS[steps.below(AUTHORS.len())];
    let others = others(store);
    match steps.below(10) {
        0 => {
            let from = steps.pick(&branches(store)).to_owned();
            *made += 1;
            store
                .create_branch(&format!("b{made}"), &from)
                .expect("branches");
        }
        1..=3 if !others.is_empty() => {
            let branch = steps.pick(&others);
            let table = if steps.below(4) == 0 { "l" } else { "t" };
            let edit = Edit {
                key: format!("{table}/{}", steps.below(12)).into_bytes(),
                value: (steps.below(8) != 0).then(|| who.as_bytes().to_vec()),
            };
            store.commit(branch, vec![edit], by(who)).expect("commits");
        }
        4 => {
            let edit = Edit {
                key: format!("t/{}", steps.below(12)).into_bytes(),
                value: Some(b"main".to_vec()),
            };
            store
                .commit(MAIN_BRANCH, vec![edit], by(who))
                .expect("commits");
        }
        5 if !others.is_empty() => {
            let into = steps.pick(&others);
            store.merge(into, MAIN_BRANCH, by(who)).ok();
        }
        6 if others.len() > 1 => {
            let (into, from) = (steps.pick(&others), steps.pick(&others));
            if into != from {
                store.merge(into, from, by(who)).ok();
            }
        }
        7 | 8 => {
            let pending = store.pending().expect("lists");
            if pending.is_empty() {
                return;
            }
            let change = &pending[steps.below(pending.len())];
            if steps.below(3) == 0 {
                store.reject(&change.branch, &change.head, by(who)).ok();
            } else {
                store.approve(&change.branch, &change.head, by(who)).ok();
            }
        }
        9 if !others.is_empty() => {
            let from = steps.pick(&others);
            store.merge(MAIN_BRANCH, from, by(who)).ok();
        }
        _ => {}
    }
}

/// The list of changes, and the keys each would change in `main`, are
/// the same kept as walked.
fn agrees(store: &MemoryStore, seed: u64, at: usize) {
    let pending = store.pending().expect("lists");
    assert_eq!(
        pending,
        store.pending_by_walking().expect("lists"),
        "seed {seed}, step {at}"
    );
    for change in &pending {
        let walked = store
            .head(MAIN_BRANCH)
            .and_then(|main| store.merge_base(main, change.head));
        let keys: Vec<_> = store
            .diff(walked.as_ref(), Some(&change.head))
            .expect("diffs")
            .into_iter()
            .map(|change| change.key)
            .collect();
        assert_eq!(
            store
                .change_keys(&change.branch, &change.head)
                .expect("waiting"),
            keys,
            "seed {seed}, step {at}, {}",
            change.branch
        );
    }
}

#[test]
fn every_change_kept_is_the_change_walking_its_line_finds() {
    for seed in 1..=SEEDS {
        let storage = Memory::default();
        let mut store = opened(&storage);
        store
            .declare_table(b"l", Engine::Latest, by("ada"))
            .expect("declares");
        let mut steps = Steps(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut made = 0;
        for at in 0..STEPS {
            step(&mut store, &mut steps, &mut made);
            agrees(&store, seed, at);
        }
        let first = store.pending().expect("lists");
        drop(store);
        let reopened = opened(&storage);
        assert_eq!(reopened.pending().expect("lists"), first, "seed {seed}");
        agrees(&reopened, seed, STEPS);
    }
}

#[test]
fn a_branch_written_to_taking_main_in_and_approved_is_never_walked() {
    let storage = Memory::default();
    let mut store = opened(&storage);
    let set = |key: &str| {
        vec![Edit {
            key: key.as_bytes().to_vec(),
            value: Some(b"v".to_vec()),
        }]
    };
    store
        .commit(MAIN_BRANCH, set("t/a"), by("ada"))
        .expect("commits");
    store.create_branch("agent", MAIN_BRANCH).expect("branches");
    let is_kept = |store: &MemoryStore| matches!(store.waiting.of("agent"), Own::Known(_));

    store
        .commit("agent", set("t/b"), by("bo"))
        .expect("commits");
    assert!(is_kept(&store));
    store
        .commit(MAIN_BRANCH, set("t/c"), by("ada"))
        .expect("commits");
    store.merge("agent", MAIN_BRANCH, by("bo")).expect("merges");
    store
        .commit("agent", set("t/d"), by("cy"))
        .expect("commits");
    assert!(is_kept(&store));
    let pending = store.pending().expect("lists");
    assert_eq!(pending, store.pending_by_walking().expect("lists"));
    assert_eq!(pending[0].authors, ["bo", "cy"]);

    store
        .approve("agent", &pending[0].head, by("ada"))
        .expect("approves");
    assert_eq!(*store.waiting.of("agent"), Own::None);
    store
        .commit("agent", set("t/e"), by("cy"))
        .expect("commits");
    assert!(is_kept(&store));
    assert_eq!(
        store.pending().expect("lists"),
        store.pending_by_walking().expect("lists")
    );
}
