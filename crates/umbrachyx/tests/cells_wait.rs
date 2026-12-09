//! Cells that wait beside a branch's tree and enter it together: a store
//! that lets them wait reads, at every moment, exactly as one that puts
//! each record's cells in at once.

use std::path::{Path, PathBuf};

use umbrachyx::log::{Edit, FileStorage};
use umbrachyx::store::{Clock, CommitId, Entering, MAIN_BRANCH, Provenance, Store};

/// A clock two stores can share the reading of: commits written in the
/// same order get the same times, and so the same ids.
struct Ticks(u64);

impl Clock for Ticks {
    fn now_micros(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

type TickStore = Store<FileStorage, Ticks>;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "umbrachyx-cells-wait-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn log(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> TickStore {
    Store::open(FileStorage::open(path).expect("opens file"), Ticks(0)).expect("opens store")
}

fn by(why: &str) -> Provenance {
    Provenance {
        who: "test".to_owned(),
        why: why.to_owned(),
        approved_by: None,
    }
}

fn set(key: &str, value: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }
}

fn remove(key: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: None,
    }
}

/// A store whose cells wait until the test moves them.
fn open_waiting(path: &Path) -> TickStore {
    let mut store = open(path);
    store.let_cells_wait(usize::MAX);
    store
}

#[test]
fn a_write_is_read_back_while_its_cell_waits() {
    let dir = TempDir::new("read-back");
    let mut store = open_waiting(&dir.log("log"));

    let first = store
        .commit(MAIN_BRANCH, vec![set("a", "1")], by("first"))
        .expect("commits");
    let second = store
        .commit(MAIN_BRANCH, vec![set("a", "2")], by("second"))
        .expect("commits");

    assert_eq!(store.cells_waiting(), 1, "the newest cell of the key waits");
    assert_eq!(store.get(MAIN_BRANCH, b"a").as_deref(), Some(&b"2"[..]));
    let history = store.history(MAIN_BRANCH, b"a");
    let writers: Vec<CommitId> = history.iter().map(|cell| cell.changed_by).collect();
    assert_eq!(writers, [second, first]);
    assert_eq!(
        store.get_at(&first, b"a").expect("reads").as_deref(),
        Some(&b"1"[..])
    );
}

#[test]
fn what_a_waiting_cell_replaced_in_the_tree_is_its_history() {
    let dir = TempDir::new("replaced");
    let mut store = open_waiting(&dir.log("log"));
    let first = store
        .commit(MAIN_BRANCH, vec![set("a", "1")], by("first"))
        .expect("commits");
    store.settle();

    let second = store
        .commit(MAIN_BRANCH, vec![set("a", "2")], by("second"))
        .expect("commits");
    let waiting: Vec<CommitId> = store
        .history(MAIN_BRANCH, b"a")
        .iter()
        .map(|cell| cell.changed_by)
        .collect();
    store.settle();
    let settled: Vec<CommitId> = store
        .history(MAIN_BRANCH, b"a")
        .iter()
        .map(|cell| cell.changed_by)
        .collect();

    assert_eq!(waiting, [second, first]);
    assert_eq!(settled, [second, first]);
}

#[test]
fn cells_written_while_others_enter_are_read_ahead_of_them() {
    let dir = TempDir::new("behind");
    let mut store = open_waiting(&dir.log("log"));
    store
        .commit(MAIN_BRANCH, vec![set("a", "1"), set("b", "1")], by("first"))
        .expect("commits");
    let entering = store.hand_cells_over().expect("cells wait");

    store
        .commit(MAIN_BRANCH, vec![set("a", "2"), remove("b")], by("second"))
        .expect("commits");
    assert_eq!(store.get(MAIN_BRANCH, b"a").as_deref(), Some(&b"2"[..]));
    assert_eq!(store.get(MAIN_BRANCH, b"b"), None);

    drop(store.take_in_entered(entering.enter()));
    assert!(!store.has_cells_entering());
    assert_eq!(store.cells_waiting(), 2);
    assert_eq!(store.get(MAIN_BRANCH, b"a").as_deref(), Some(&b"2"[..]));
    assert_eq!(store.get(MAIN_BRANCH, b"b"), None);
    assert_eq!(store.history(MAIN_BRANCH, b"a").len(), 2);
    assert_eq!(store.history(MAIN_BRANCH, b"b").len(), 2);
}

/// The commits that changed `key`, newest first.
fn writers(store: &TickStore, key: &str) -> Vec<CommitId> {
    let history = store.history(MAIN_BRANCH, key.as_bytes());
    history.iter().map(|cell| cell.changed_by).collect()
}

/// A key written twice among the cells handed over and twice more behind
/// them: each cell names the one before it whether that one is in the
/// tree, on its way in, or waiting, and whichever of them have gone in.
#[test]
fn the_history_of_a_key_written_while_its_cells_enter_keeps_its_order() {
    let dir = TempDir::new("order");
    let mut store = open_waiting(&dir.log("log"));
    let commit = |store: &mut TickStore, value: &str| {
        let edits = vec![set("a", value), set(&format!("other{value}"), value)];
        store
            .commit(MAIN_BRANCH, edits, by(value))
            .expect("commits")
    };
    let in_tree = commit(&mut store, "0");
    store.settle();
    let first_out = commit(&mut store, "1");
    let last_out = commit(&mut store, "2");
    let entering = store.hand_cells_over().expect("cells wait");
    let first_behind = commit(&mut store, "3");
    let last_behind = commit(&mut store, "4");
    let order = [last_behind, first_behind, last_out, first_out, in_tree];

    assert_eq!(writers(&store, "a"), order, "while the first cells are out");
    for (at, id) in order.iter().enumerate() {
        let value = (order.len() - 1 - at).to_string();
        assert_eq!(
            store.get_at(id, b"a").expect("reads").as_deref(),
            Some(value.as_bytes())
        );
    }
    drop(store.take_in_entered(entering.enter()));
    assert_eq!(writers(&store, "a"), order, "once they are in");
    let behind = store.hand_cells_over().expect("cells wait");
    assert_eq!(writers(&store, "a"), order, "while the later cells are out");
    drop(store.take_in_entered(behind.enter()));
    assert_eq!(writers(&store, "a"), order, "once every cell is in");
    assert_eq!(store.cells_waiting(), 0);
}

/// As above, with every cell put in at once while the first are out.
#[test]
fn the_history_of_a_key_keeps_its_order_when_cells_out_are_settled_here() {
    let dir = TempDir::new("order-settled");
    let mut store = open_waiting(&dir.log("log"));
    let commit = |store: &mut TickStore, value: &str| {
        store
            .commit(MAIN_BRANCH, vec![set("a", value)], by(value))
            .expect("commits")
    };
    let first_out = commit(&mut store, "1");
    let entering = store.hand_cells_over().expect("cells wait");
    let first_behind = commit(&mut store, "2");
    let last_behind = commit(&mut store, "3");
    let order = [last_behind, first_behind, first_out];

    store.settle();
    assert_eq!(writers(&store, "a"), order);
    drop(store.take_in_entered(entering.enter()));
    assert_eq!(writers(&store, "a"), order, "the tree brought late is left");
}

#[test]
fn a_tree_made_of_cells_that_entered_another_way_is_left() {
    let dir = TempDir::new("left");
    let mut store = open_waiting(&dir.log("log"));
    store
        .commit(MAIN_BRANCH, vec![set("a", "1")], by("first"))
        .expect("commits");
    let entering = store.hand_cells_over().expect("cells wait");
    store
        .commit(MAIN_BRANCH, vec![set("a", "2")], by("second"))
        .expect("commits");

    store.settle();
    store
        .commit(MAIN_BRANCH, vec![set("a", "3")], by("third"))
        .expect("commits");
    let later = store.hand_cells_over().expect("cells wait");
    // The tree made of the first cells would put the key back to 1.
    drop(store.take_in_entered(entering.enter()));

    assert!(store.has_cells_entering(), "the later cells are still out");
    assert_eq!(store.get(MAIN_BRANCH, b"a").as_deref(), Some(&b"3"[..]));
    drop(store.take_in_entered(later.enter()));
    assert_eq!(store.get(MAIN_BRANCH, b"a").as_deref(), Some(&b"3"[..]));
    assert_eq!(store.history(MAIN_BRANCH, b"a").len(), 3);
}

#[test]
fn a_store_reopened_puts_every_cell_in() {
    let dir = TempDir::new("reopen");
    let mut store = open_waiting(&dir.log("log"));
    for round in 0..300 {
        let key = format!("k{:02}", round % 50);
        store
            .commit(MAIN_BRANCH, vec![set(&key, &round.to_string())], by("fill"))
            .expect("commits");
    }
    let held = store.entries(MAIN_BRANCH);
    let history = store.history(MAIN_BRANCH, b"k07");
    drop(store);

    let store = open(&dir.log("log"));

    assert_eq!(store.cells_waiting(), 0);
    assert_eq!(store.entries(MAIN_BRANCH), held);
    assert_eq!(store.history(MAIN_BRANCH, b"k07"), history);
    assert_eq!(history.len(), 6);
}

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

const KEYS: u64 = 40;

fn key(n: u64) -> String {
    format!("k:{n:02}")
}

fn random_edits(rng: &mut Rng) -> Vec<Edit> {
    (0..1 + rng.below(4))
        .map(|_| {
            let key = key(rng.below(KEYS));
            if rng.below(5) == 0 {
                remove(&key)
            } else {
                set(&key, &rng.below(1_000).to_string())
            }
        })
        .collect()
}

/// Everything a reader can ask, of both stores.
fn assert_read_alike(plain: &TickStore, waits: &TickStore, commits: &[CommitId], rng: &mut Rng) {
    let branches: Vec<String> = plain.branches().map(str::to_owned).collect();
    assert_eq!(waits.branches().collect::<Vec<_>>(), branches);
    let (view, plain_view) = (waits.view(), plain.view());
    for branch in &branches {
        // What other threads read: the keys in order, a page of them
        // from the middle, and each value.
        assert_eq!(
            view.keys(branch, 0, usize::MAX),
            plain_view.keys(branch, 0, usize::MAX),
            "{branch}"
        );
        assert_eq!(
            view.keys(branch, 7, 9),
            plain_view.keys(branch, 7, 9),
            "{branch}"
        );
        for n in 0..KEYS {
            let key = key(n);
            assert_eq!(
                view.get(branch, key.as_bytes()),
                plain_view.get(branch, key.as_bytes()),
                "{branch}"
            );
        }
        assert_eq!(waits.head(branch), plain.head(branch), "{branch}");
        assert_eq!(waits.entries(branch), plain.entries(branch), "{branch}");
        assert_eq!(
            waits.cells(branch, None, usize::MAX),
            plain.cells(branch, None, usize::MAX),
            "{branch}"
        );
        for n in 0..KEYS {
            let key = key(n);
            let key = key.as_bytes();
            assert_eq!(waits.get(branch, key), plain.get(branch, key), "{branch}");
            assert_eq!(waits.cell(branch, key), plain.cell(branch, key), "{branch}");
            assert_eq!(
                waits.history(branch, key),
                plain.history(branch, key),
                "{branch}"
            );
        }
    }
    if commits.is_empty() {
        return;
    }
    let at = &commits[rng.below(commits.len() as u64) as usize];
    let other = &commits[rng.below(commits.len() as u64) as usize];
    assert_eq!(waits.entries_at(at), plain.entries_at(at));
    let key = key(rng.below(KEYS));
    assert_eq!(
        waits.get_at(at, key.as_bytes()).expect("reads"),
        plain.get_at(at, key.as_bytes()).expect("reads")
    );
    assert_eq!(
        waits.diff(Some(at), Some(other)).expect("diffs"),
        plain.diff(Some(at), Some(other)).expect("diffs")
    );
    assert_eq!(
        waits.diff(None, Some(at)).expect("diffs"),
        plain.diff(None, Some(at)).expect("diffs")
    );
}

#[test]
fn a_store_whose_cells_wait_reads_as_one_whose_cells_do_not() {
    for seed in 1..=12_u64 {
        let dir = TempDir::new(&format!("alike-{seed}"));
        let mut plain = open(&dir.log("plain"));
        let mut waits = open_waiting(&dir.log("waits"));
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut branches = vec![MAIN_BRANCH.to_owned()];
        let mut commits: Vec<CommitId> = Vec::new();
        let mut entering: Option<Entering> = None;
        for step in 0..250 {
            let branch = branches[rng.below(branches.len() as u64) as usize].clone();
            match rng.below(100) {
                0..70 => {
                    let edits = random_edits(&mut rng);
                    let id = plain
                        .commit(&branch, edits.clone(), by("write"))
                        .expect("commits");
                    let same = waits.commit(&branch, edits, by("write")).expect("commits");
                    assert_eq!(same, id);
                    commits.push(id);
                }
                70..76 => {
                    let name = format!("branch-{step}");
                    plain.create_branch(&name, &branch).expect("branches");
                    waits.create_branch(&name, &branch).expect("branches");
                    branches.push(name);
                }
                76..86 => {
                    let from = branches[rng.below(branches.len() as u64) as usize].clone();
                    let merged = plain.merge(&branch, &from, by("merge"));
                    let same = waits.merge(&branch, &from, by("merge"));
                    assert_eq!(format!("{same:?}"), format!("{merged:?}"));
                    commits.extend(plain.head(&branch));
                }
                86..92 => {
                    if let Some(head) = plain.head(&branch) {
                        let reverted = plain.revert(&branch, &head, by("undo"));
                        let same = waits.revert(&branch, &head, by("undo"));
                        assert_eq!(format!("{same:?}"), format!("{reverted:?}"));
                        commits.extend(plain.head(&branch));
                    }
                }
                _ => {}
            }
            match rng.below(100) {
                0..30 => {
                    if entering.is_none() {
                        entering = waits.hand_cells_over();
                    }
                }
                30..50 => {
                    if let Some(entering) = entering.take() {
                        drop(waits.take_in_entered(entering.enter()));
                    }
                }
                50..55 => waits.settle(),
                _ => {}
            }
            assert_read_alike(&plain, &waits, &commits, &mut rng);
        }
    }
}
