//! Naming a commit: a branch, a branch and `~n`, or the start of an id.

use std::collections::HashMap;
use std::path::PathBuf;

use umbrachyx::log::{Edit, FileStorage};
use umbrachyx::store::{CommitId, MAIN_BRANCH, Provenance, Store, StoreError, SystemClock, hex};

/// Enough commits that two of them share the first four hex digits of
/// their ids: with 65,536 such starts, 1,000 ids share one almost surely.
const COMMITS: usize = 1_000;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-resolve-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A store with `COMMITS` commits on `main`, and their ids, oldest first.
fn written(dir: &TempDir) -> (Store<FileStorage, SystemClock>, Vec<CommitId>) {
    let storage = FileStorage::open(&dir.0.join("log")).expect("opens file");
    let mut store = Store::open(storage, SystemClock).expect("opens store");
    let ids = (0..COMMITS)
        .map(|n| {
            let edit = Edit {
                key: format!("key:{n}").into_bytes(),
                value: Some(b"v".to_vec()),
            };
            let provenance = Provenance {
                who: "test".to_owned(),
                why: "resolve".to_owned(),
                approved_by: None,
            };
            store
                .commit(MAIN_BRANCH, vec![edit], provenance)
                .expect("commits")
        })
        .collect();
    (store, ids)
}

#[test]
fn a_branch_names_its_latest_commit_and_steps_back_along_its_line() {
    let dir = TempDir::new("steps");
    let (store, ids) = written(&dir);

    assert_eq!(
        store.resolve(MAIN_BRANCH).expect("resolves"),
        ids[COMMITS - 1]
    );
    assert_eq!(store.resolve("main~0").expect("resolves"), ids[COMMITS - 1]);
    assert_eq!(store.resolve("main~2").expect("resolves"), ids[COMMITS - 3]);
    let first = format!("main~{}", COMMITS - 1);
    assert_eq!(store.resolve(&first).expect("resolves"), ids[0]);
}

#[test]
fn a_step_past_the_first_commit_counts_the_whole_line() {
    let dir = TempDir::new("too-far");
    let (store, _) = written(&dir);

    let name = format!("main~{COMMITS}");
    let error = store.resolve(&name).expect_err("goes back too far");

    assert!(
        matches!(&error, StoreError::TooFarBack { commits, .. } if *commits == COMMITS),
        "{error}"
    );
}

#[test]
fn the_start_of_an_id_names_the_one_commit_it_starts() {
    let dir = TempDir::new("prefix");
    let (store, ids) = written(&dir);
    let id = ids[COMMITS / 2];
    let full = hex(&id);

    for len in [5, 12, 64] {
        assert_eq!(store.resolve(&full[..len]).expect("resolves"), id, "{len}");
    }
    let shouted = full[..9].to_ascii_uppercase();
    assert_eq!(store.resolve(&shouted).expect("resolves"), id);
}

#[test]
fn a_start_shared_by_two_commits_or_by_none_names_none() {
    let dir = TempDir::new("ambiguous");
    let (store, ids) = written(&dir);
    let mut starts: HashMap<String, usize> = HashMap::new();
    for id in &ids {
        *starts.entry(hex(id)[..4].to_owned()).or_default() += 1;
    }
    let shared = starts
        .iter()
        .find(|(_, count)| **count > 1)
        .map(|(start, _)| start.clone())
        .expect("two of the ids share a start");
    let unused = (0..=u16::MAX)
        .map(|n| format!("{n:04x}"))
        .find(|start| !starts.contains_key(start))
        .expect("most starts are unused");

    assert!(matches!(
        store.resolve(&shared),
        Err(StoreError::AmbiguousName(_))
    ));
    assert!(matches!(
        store.resolve(&unused),
        Err(StoreError::UnknownName(_))
    ));
    assert!(matches!(
        store.resolve("abc"),
        Err(StoreError::UnknownName(_))
    ));
    assert!(matches!(
        store.resolve("ghij"),
        Err(StoreError::UnknownName(_))
    ));
}
