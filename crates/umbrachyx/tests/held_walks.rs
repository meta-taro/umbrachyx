//! Walks over a branch for a reader held to some keys: only those keys
//! are counted and returned, so neither a page nor the place it ends says
//! how many other keys there are.

use std::path::PathBuf;

use umbrachyx::log::{Edit, Engine, FileStorage};
use umbrachyx::store::{MAIN_BRANCH, Provenance, Store, SystemClock, Walk};

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-held-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn by(who: &str) -> Provenance {
    Provenance {
        who: who.to_owned(),
        why: "seed".to_owned(),
        approved_by: None,
    }
}

fn set(key: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: Some(b"1".to_vec()),
    }
}

fn remove(key: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: None,
    }
}

/// Main holds a guild, three players with gems and an email each, a key
/// that is the prefix `player/` itself, and a shop; a table that keeps no
/// history holds two sessions of players and one of a guest.
fn seeded(dir: &TempDir) -> Store<FileStorage, SystemClock> {
    let storage = FileStorage::open(&dir.0.join("log")).expect("opens file");
    let mut store = Store::open(storage, SystemClock).expect("opens store");
    store
        .declare_table(b"session", Engine::Plain, by("ops:seed"))
        .expect("declares");
    let keys = [
        "guild/1/gems",
        "player/",
        "player/1/email",
        "player/1/gems",
        "player/2/email",
        "player/2/gems",
        "player/3/email",
        "player/3/gems",
        "shop/1/gems",
    ];
    store
        .commit(
            MAIN_BRANCH,
            keys.iter().map(|key| set(key)).collect(),
            by("ops:seed"),
        )
        .expect("commits");
    store
        .put(vec![
            set("session/player/1/gems"),
            set("session/guest/gems"),
            set("session/player/2/gems"),
        ])
        .expect("puts");
    store
}

fn gems(key: &[u8]) -> bool {
    key.ends_with(b"/gems")
}

fn text(keys: impl IntoIterator<Item = impl AsRef<[u8]>>) -> Vec<String> {
    keys.into_iter()
        .map(|key| String::from_utf8(key.as_ref().to_vec()).expect("text"))
        .collect()
}

/// The keys one walk of cells returns, and where to go on.
fn walk(
    store: &Store<FileStorage, SystemClock>,
    prefix: &str,
    after: Option<&str>,
    limit: usize,
    examine: usize,
) -> (Vec<String>, Option<String>) {
    let (cells, resume) = store.cells_within(&Walk {
        branch: MAIN_BRANCH,
        prefix: prefix.as_bytes(),
        after: after.map(str::as_bytes),
        admits: &gems,
        limit,
        examine,
    });
    let resume = resume.map(|key| String::from_utf8(key.to_vec()).expect("text"));
    (text(cells.iter().map(|(key, _)| key)), resume)
}

#[test]
fn a_walk_of_cells_returns_the_admitted_keys_under_the_prefix_and_no_other() {
    let dir = TempDir::new("cells");
    let store = seeded(&dir);

    let (players, resume) = walk(&store, "player/", None, 100, 100);
    let (one, _) = walk(&store, "player/2/", None, 100, 100);
    let (all, _) = walk(&store, "", None, 100, 100);
    let (none, _) = walk(&store, "nobody/", None, 100, 100);

    assert_eq!(players, ["player/1/gems", "player/2/gems", "player/3/gems"]);
    assert_eq!(resume, None);
    assert_eq!(one, ["player/2/gems"]);
    assert_eq!(all.len(), 5, "{all:?}");
    assert!(none.is_empty(), "{none:?}");
}

#[test]
fn a_key_that_is_the_prefix_itself_is_walked_first() {
    let dir = TempDir::new("exact");
    let store = seeded(&dir);
    let any = |_: &[u8]| true;

    let (cells, _) = store.cells_within(&Walk {
        branch: MAIN_BRANCH,
        prefix: b"player/",
        after: None,
        admits: &any,
        limit: 2,
        examine: 100,
    });

    assert_eq!(
        text(cells.iter().map(|(key, _)| key)),
        ["player/", "player/1/email"]
    );
}

#[test]
fn a_walk_of_cells_that_stops_early_says_where_to_go_on() {
    let dir = TempDir::new("resume");
    let store = seeded(&dir);

    // Full after one cell.
    let (first, resume) = walk(&store, "player/", None, 1, 100);
    let (rest, end) = walk(&store, "player/", resume.as_deref(), 100, 100);
    // Stopped after reading two entries, none of them admitted.
    let (few, tired) = walk(&store, "player/", Some("player/1/gems"), 100, 1);
    // A place before the prefix starts at the prefix; one past it is the end.
    let (from_before, _) = walk(&store, "player/", Some("guild/1/gems"), 100, 100);
    let (from_past, past) = walk(&store, "player/", Some("shop/1/gems"), 100, 100);

    assert_eq!(first, ["player/1/gems"]);
    assert_eq!(rest, ["player/2/gems", "player/3/gems"]);
    assert_eq!(end, None);
    assert!(few.is_empty(), "{few:?}");
    assert_eq!(tired.as_deref(), Some("player/2/email"));
    assert_eq!(from_before.len(), 3);
    assert!(from_past.is_empty() && past.is_none());
}

#[test]
fn a_walk_of_keys_counts_only_the_keys_admitted() {
    let dir = TempDir::new("keys");
    let mut store = seeded(&dir);
    store
        .commit(MAIN_BRANCH, vec![remove("player/2/gems")], by("ops:seed"))
        .expect("commits");
    let view = store.view();
    let players = |key: &[u8]| gems(key) && key.windows(7).any(|part| part == b"player/");

    let mut walked = Vec::new();
    let mut steps = 0;
    let mut skip = 0;
    loop {
        let (keys, has_more) = view.keys_where(MAIN_BRANCH, skip, 1, players);
        walked.extend(text(keys));
        steps += 1;
        skip += 1;
        if !has_more {
            break;
        }
    }
    let (all, more) = view.keys_where(MAIN_BRANCH, 0, 100, players);
    let (none, none_more) = view.keys_where(MAIN_BRANCH, 0, 100, |_| false);

    // Two of the tree's, then the two of the table that keeps no
    // history, in no order. The removed key is passed over but counted,
    // as in a walk of every key; the guild, the emails, the shop and the
    // guest's session are not.
    assert_eq!(walked[..2], ["player/1/gems", "player/3/gems"]);
    let mut sessions = walked[2..].to_vec();
    sessions.sort();
    assert_eq!(sessions, ["session/player/1/gems", "session/player/2/gems"]);
    assert_eq!(steps, 5);
    assert_eq!(all.len(), 4);
    assert!(!more);
    assert!(none.is_empty() && !none_more);
}
