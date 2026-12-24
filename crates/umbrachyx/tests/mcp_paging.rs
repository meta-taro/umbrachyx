//! `history` and `diff` over MCP come back a page at a time: an agent
//! holds everything it reads as context, so a long history or a large diff
//! must not arrive whole. Each page names the next with a cursor that
//! points at fixed commits, and the token is asked again for every page.
//!
//! Each test makes its own root key and store in a temporary directory.
//! The data is synthetic: players, gems and items.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use biscuit_auth::KeyPair;
use serde_json::{Value, json};
use umbrachyx::capability::{self, Grant, Narrowing, Operation};
use umbrachyx::log::{Edit, FileStorage};
use umbrachyx::mcp::Session;
use umbrachyx::store::{MAIN_BRANCH, Provenance, Store, SystemClock};

type FileStore = Store<FileStorage, SystemClock>;
type FileSession = Session<FileStorage, SystemClock>;

const BRANCH: &str = "agent/support";
const GEMS: &str = "player/42/gems";
const HOUR: Duration = Duration::from_secs(3_600);
/// A token's expiry is kept to the second, so a test that waits for one
/// to pass waits two.
const SECOND: Duration = Duration::from_secs(1);
/// What a call without `limit` returns at most, and what any call does.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "umbrachyx-mcp-paging-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set(key: &str, value: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }
}

fn by(who: &str, why: &str) -> Provenance {
    Provenance {
        who: who.to_owned(),
        why: why.to_owned(),
        approved_by: None,
    }
}

fn empty_store(dir: &TempDir) -> FileStore {
    let storage = FileStorage::open(&dir.0.join("log")).expect("opens file");
    Store::open(storage, SystemClock).expect("opens store")
}

/// Main with player 42's gems written `changes` times: 0, 1, 2 and so on.
fn store_with_history(dir: &TempDir, changes: usize) -> FileStore {
    let mut store = empty_store(dir);
    for n in 0..changes {
        store
            .commit(
                MAIN_BRANCH,
                vec![set(GEMS, &n.to_string())],
                by("game:shop", "bought a potion"),
            )
            .expect("commits");
    }
    store
}

fn slot(n: usize) -> String {
    format!("player/42/bag/{n:03}/item")
}

/// Main with `slots` items in player 42's bag, and a branch `event` that
/// changed every one of them, an email in each slot and another player's
/// gems, which the token cannot read.
fn store_with_diff(dir: &TempDir, slots: usize) -> FileStore {
    let mut store = empty_store(dir);
    let items = (0..slots).map(|n| set(&slot(n), "potion")).collect();
    store
        .commit(MAIN_BRANCH, items, by("game:onboarding", "starter grant"))
        .expect("commits");
    store.create_branch("event", MAIN_BRANCH).expect("branches");
    let mut edits: Vec<Edit> = (0..slots).map(|n| set(&slot(n), "pumpkin")).collect();
    edits.extend((0..slots).map(|n| set(&format!("player/42/bag/{n:03}/email"), "x")));
    edits.push(set("player/7/gems", "1030"));
    edits.push(set("player/99/gems", "1"));
    store
        .commit("event", edits, by("ops:events", "halloween reward"))
        .expect("commits");
    store
}

/// Player 42's gems and items, read and write.
fn grant(expires: SystemTime) -> Grant<'static> {
    Grant {
        operations: &[Operation::Read, Operation::Write],
        key_prefix: "player/42/",
        columns: &["gems", "item"],
        purpose: "answer ticket 8812",
        expires,
        subject: "agent:support",
        branch: BRANCH,
    }
}

fn session_until(store: FileStore, expires: SystemTime) -> FileSession {
    let root = KeyPair::new();
    let token = capability::issue(&root, &grant(expires)).expect("issues");
    Session::new(store, &token, root.public()).expect("starts")
}

fn session(store: FileStore) -> FileSession {
    session_until(store, SystemTime::now() + HOUR)
}

/// Calls a tool and returns its text and whether it is an error.
fn call(session: &mut FileSession, tool: &str, arguments: Value) -> (Value, bool) {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments},
    });
    let reply = session
        .handle(&request.to_string())
        .expect("a request gets a reply");
    let reply: Value = serde_json::from_str(&reply).expect("replies with JSON");
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("has text");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let body = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()));
    (body, is_error)
}

/// Calls a tool that must answer, and returns the page.
fn page(session: &mut FileSession, tool: &str, arguments: Value) -> Value {
    let (page, is_error) = call(session, tool, arguments);
    assert!(!is_error, "{page}");
    page
}

/// The same call again for the page after `page`.
fn after(arguments: &Value, page: &Value) -> Value {
    let mut arguments = arguments.clone();
    arguments["after"] = page["next"].clone();
    arguments
}

fn changes(page: &Value) -> &Vec<Value> {
    page["changes"].as_array().expect("lists changes")
}

/// Every change from the first page to the last, and how many pages.
fn all_pages(session: &mut FileSession, tool: &str, arguments: &Value) -> (Vec<Value>, usize) {
    let mut current = page(session, tool, arguments.clone());
    let mut all = changes(&current).clone();
    let mut pages = 1;
    while current["more"] == true {
        assert!(current["next"].is_string(), "{current}");
        current = page(session, tool, after(arguments, &current));
        all.extend(changes(&current).iter().cloned());
        pages += 1;
    }
    assert_eq!(current["next"], Value::Null, "the last page names no next");
    (all, pages)
}

#[test]
fn history_comes_a_page_at_a_time_newest_first() {
    let dir = TempDir::new("history-pages");
    let mut session = session(store_with_history(&dir, 120));
    let arguments = json!({"key": GEMS});

    let first = page(&mut session, "history", arguments.clone());
    let (all, pages) = all_pages(&mut session, "history", &arguments);

    assert_eq!(changes(&first).len(), DEFAULT_LIMIT);
    assert_eq!(first["more"], true);
    assert_eq!(pages, 3);
    let values: Vec<String> = all
        .iter()
        .map(|change| change["value"].as_str().expect("a value").to_owned())
        .collect();
    let expected: Vec<String> = (0..120).rev().map(|n| n.to_string()).collect();
    assert_eq!(values, expected, "every change once, newest first");
}

#[test]
fn a_short_history_is_one_page_with_no_next() {
    let dir = TempDir::new("history-short");
    let mut session = session(store_with_history(&dir, DEFAULT_LIMIT));

    let only = page(&mut session, "history", json!({"key": GEMS}));

    assert_eq!(changes(&only).len(), DEFAULT_LIMIT);
    assert_eq!(only["more"], false);
    assert_eq!(only["next"], Value::Null);
}

#[test]
fn limit_sets_the_page_up_to_the_most_a_page_holds() {
    let dir = TempDir::new("history-limit");
    let mut session = session(store_with_history(&dir, MAX_LIMIT + 5));

    let small = page(&mut session, "history", json!({"key": GEMS, "limit": 7}));
    let large = page(
        &mut session,
        "history",
        json!({"key": GEMS, "limit": 100_000}),
    );

    assert_eq!(changes(&small).len(), 7);
    assert_eq!(changes(&large).len(), MAX_LIMIT);
    assert_eq!(large["more"], true);
    for limit in [json!(0), json!(-1), json!("ten"), json!(1.5)] {
        let (refused, is_error) = call(
            &mut session,
            "history",
            json!({"key": GEMS, "limit": limit}),
        );
        assert!(is_error, "{limit}: {refused}");
    }
}

/// The cursor names the last commit shown, so commits made while the agent
/// reads neither repeat a change nor skip one.
#[test]
fn a_history_cursor_holds_while_the_key_is_written() {
    let dir = TempDir::new("history-stable");
    let mut session = session(store_with_history(&dir, 6));
    let arguments = json!({"key": GEMS, "branch": BRANCH, "limit": 2});
    for gems in ["a", "b", "c"] {
        let written = json!({"set": {GEMS: gems}, "why": "refund"});
        page(&mut session, "commit", written);
    }

    let first = page(&mut session, "history", arguments.clone());
    for gems in ["d", "e"] {
        let written = json!({"set": {GEMS: gems}, "why": "refund"});
        page(&mut session, "commit", written);
    }
    let second = page(&mut session, "history", after(&arguments, &first));
    let third = page(&mut session, "history", after(&arguments, &second));

    let values = |page: &Value| -> Vec<Value> {
        changes(page)
            .iter()
            .map(|change| change["value"].clone())
            .collect()
    };
    assert_eq!(values(&first), [json!("c"), json!("b")]);
    assert_eq!(values(&second), [json!("a"), json!("5")]);
    assert_eq!(values(&third), [json!("4"), json!("3")]);
}

/// A cursor is not a capability: it only says where to go on, and only on
/// the branch and key it came from.
#[test]
fn a_history_cursor_from_another_branch_or_made_up_is_refused() {
    let dir = TempDir::new("history-cursor");
    let mut session = session(store_with_history(&dir, 6));
    for gems in ["a", "b", "c"] {
        let written = json!({"set": {GEMS: gems}, "why": "refund"});
        page(&mut session, "commit", written);
    }
    let own = json!({"key": GEMS, "branch": BRANCH, "limit": 2});
    let first = page(&mut session, "history", own.clone());

    let on_main = json!({"key": GEMS, "branch": "main", "after": first["next"]});
    let (crossed, crossed_is_error) = call(&mut session, "history", on_main);
    let made_up = [
        json!("h1"),
        json!("next"),
        json!(format!("h1.{}", "0".repeat(64))),
        json!(format!("d1.{}", "0".repeat(64))),
        json!(7),
    ];

    assert!(crossed_is_error, "{crossed}");
    assert!(
        crossed.as_str().is_some_and(|text| text.contains("after")),
        "{crossed}"
    );
    for cursor in made_up {
        let mut arguments = own.clone();
        arguments["after"] = cursor.clone();
        let (refused, is_error) = call(&mut session, "history", arguments);
        assert!(is_error, "{cursor}: {refused}");
    }
}

#[test]
fn the_token_is_asked_again_for_every_page_of_a_history() {
    let dir = TempDir::new("history-recheck");
    // The store first: a slow machine can take longer than the token's
    // life to write it, and the first page must be read while it is good.
    let store = store_with_history(&dir, 6);
    let expires = SystemTime::now() + 2 * SECOND;
    let mut session = session_until(store, expires);
    let arguments = json!({"key": GEMS, "limit": 2});

    let first = page(&mut session, "history", arguments.clone());
    let other_key = json!({"key": "player/7/gems", "after": first["next"]});
    let (outside, outside_is_error) = call(&mut session, "history", other_key);
    std::thread::sleep(3 * SECOND + SECOND / 10);
    let (expired, expired_is_error) = call(&mut session, "history", after(&arguments, &first));

    assert!(outside_is_error, "{outside}");
    assert!(
        outside.as_str().is_some_and(|t| t.starts_with("refused")),
        "{outside}"
    );
    assert!(expired_is_error, "{expired}");
    assert!(
        expired.as_str().is_some_and(|t| t.starts_with("refused")),
        "{expired}"
    );
}

#[test]
fn a_diff_comes_a_page_at_a_time_in_key_order() {
    let dir = TempDir::new("diff-pages");
    let mut session = session(store_with_diff(&dir, 120));
    let arguments = json!({"from": "main", "to": "event"});

    let first = page(&mut session, "diff", arguments.clone());
    let (all, pages) = all_pages(&mut session, "diff", &arguments);

    assert_eq!(changes(&first).len(), DEFAULT_LIMIT);
    assert_eq!(first["more"], true);
    assert_eq!(first["omitted_tables"], json!([]));
    assert_eq!(pages, 3);
    let keys: Vec<Value> = all.iter().map(|change| change["key"].clone()).collect();
    let expected: Vec<Value> = (0..120).map(|n| json!(slot(n))).collect();
    assert_eq!(keys, expected, "only the keys the token reads, each once");
    assert_eq!(
        all[0],
        json!({"key": slot(0), "before": "potion", "after": "pumpkin", "erased": false})
    );
}

/// Whether more remains is decided by the keys the token can read: the
/// other player's keys after the last page do not count.
#[test]
fn a_diff_page_ending_at_the_last_readable_key_has_no_next() {
    let dir = TempDir::new("diff-exact");
    let mut session = session(store_with_diff(&dir, DEFAULT_LIMIT));

    let only = page(&mut session, "diff", json!({"from": "main", "to": "event"}));

    assert_eq!(changes(&only).len(), DEFAULT_LIMIT);
    assert_eq!(only["more"], false);
    assert_eq!(only["next"], Value::Null);
}

/// The cursor names the two commits the first page compared, so the pages
/// after it show the same diff however the branches have moved since.
#[test]
fn a_diff_cursor_holds_while_the_branch_is_written() {
    let dir = TempDir::new("diff-stable");
    let mut session = session(store_with_diff(&dir, 2));
    let arguments = json!({"from": "main", "to": BRANCH, "limit": 2});
    let written = json!({
        "set": {slot(1): "a", slot(3): "a", slot(5): "a", slot(7): "a"},
        "why": "refund",
    });
    page(&mut session, "commit", written);

    let first = page(&mut session, "diff", arguments.clone());
    let written = json!({
        "set": {slot(0): "b", slot(4): "b", slot(5): "b", slot(9): "b"},
        "why": "second refund",
    });
    page(&mut session, "commit", written);
    let second = page(&mut session, "diff", after(&arguments, &first));
    let afresh = page(&mut session, "diff", arguments.clone());

    let shown = |page: &Value| -> Vec<(Value, Value)> {
        changes(page)
            .iter()
            .map(|change| (change["key"].clone(), change["after"].clone()))
            .collect()
    };
    assert_eq!(
        shown(&first),
        [(json!(slot(1)), json!("a")), (json!(slot(3)), json!("a"))]
    );
    assert_eq!(first["more"], true);
    assert_eq!(
        shown(&second),
        [(json!(slot(5)), json!("a")), (json!(slot(7)), json!("a"))],
        "the commits the first page compared, not the branch as it is now"
    );
    assert_eq!(second["more"], false);
    assert_eq!(
        shown(&afresh),
        [(json!(slot(0)), json!("b")), (json!(slot(1)), json!("a"))],
        "without a cursor, the branch as it is now"
    );
}

/// A cursor cannot point a diff at commits its names do not lead to: a
/// token narrowed to one branch would otherwise read another through it.
#[test]
fn a_diff_cursor_naming_other_commits_or_made_up_is_refused() {
    let dir = TempDir::new("diff-cursor");
    let mut session = session(store_with_diff(&dir, 6));
    let written = json!({"set": {slot(0): "a", slot(1): "a", slot(2): "a"}, "why": "refund"});
    page(&mut session, "commit", written);
    let event = json!({"from": "main", "to": "event", "limit": 2});
    let first = page(&mut session, "diff", event.clone());

    let own = json!({"from": "main", "to": BRANCH, "after": first["next"]});
    let (crossed, crossed_is_error) = call(&mut session, "diff", own);
    let made_up = [
        json!("d1"),
        json!("d1.zz.zz.00"),
        json!(format!("d1.{0}.{0}.00", "0".repeat(64))),
        json!(format!("h1.{}", "0".repeat(64))),
        json!(false),
    ];

    assert!(crossed_is_error, "{crossed}");
    assert!(
        crossed.as_str().is_some_and(|text| text.contains("after")),
        "{crossed}"
    );
    for cursor in made_up {
        let mut arguments = event.clone();
        arguments["after"] = cursor.clone();
        let (refused, is_error) = call(&mut session, "diff", arguments);
        assert!(is_error, "{cursor}: {refused}");
    }
}

#[test]
fn the_token_is_asked_again_for_every_page_of_a_diff() {
    let dir = TempDir::new("diff-recheck");
    // The store first, as for the history: the first page is read while
    // the token is good however long the store took to write.
    let store = store_with_diff(&dir, 6);
    let expires = SystemTime::now() + 2 * SECOND;
    let mut session = session_until(store, expires);
    let arguments = json!({"from": "main", "to": "event", "limit": 2});

    let first = page(&mut session, "diff", arguments.clone());
    std::thread::sleep(3 * SECOND + SECOND / 10);
    let (expired, is_error) = call(&mut session, "diff", after(&arguments, &first));

    assert!(is_error, "{expired}");
    assert!(
        expired.as_str().is_some_and(|t| t.starts_with("refused")),
        "{expired}"
    );
}

/// A token narrowed after it was issued decides each page too: the cursor
/// of a wider token's page shows a narrower one nothing more.
#[test]
fn a_narrowed_token_pages_through_only_what_it_reads() {
    let dir = TempDir::new("diff-narrowed");
    let root = KeyPair::new();
    let token = capability::issue(&root, &grant(SystemTime::now() + HOUR)).expect("issues");
    let narrowing = Narrowing {
        key_prefix: Some("player/42/bag/00"),
        ..Narrowing::default()
    };
    let narrowed = capability::narrow(&token, root.public(), &narrowing).expect("narrows");
    let mut session =
        Session::new(store_with_diff(&dir, 30), &narrowed, root.public()).expect("starts");
    let arguments = json!({"from": "main", "to": "event", "limit": 4});

    let (all, pages) = all_pages(&mut session, "diff", &arguments);

    let keys: Vec<Value> = all.iter().map(|change| change["key"].clone()).collect();
    let expected: Vec<Value> = (0..10).map(|n| json!(slot(n))).collect();
    assert_eq!(keys, expected);
    assert_eq!(pages, 3);
}

/// Rows are counted, but values are as long as they are: a page also ends
/// when it has grown past what an agent should be handed at once.
#[test]
fn a_page_of_long_values_ends_early_and_names_the_next() {
    let dir = TempDir::new("history-bytes");
    let mut store = empty_store(&dir);
    let long = "g".repeat(16 * 1024);
    for n in 0..12 {
        store
            .commit(
                MAIN_BRANCH,
                vec![set(GEMS, &format!("{n}:{long}"))],
                by("game:shop", "bought a potion"),
            )
            .expect("commits");
    }
    let mut session = session(store);
    let arguments = json!({"key": GEMS});

    let first = page(&mut session, "history", arguments.clone());
    let (all, pages) = all_pages(&mut session, "history", &arguments);

    assert!(changes(&first).len() < 12, "the page stopped at its size");
    assert!(!changes(&first).is_empty(), "a page always moves on");
    assert!(
        first.to_string().len() <= 96 * 1024,
        "{}",
        first.to_string().len()
    );
    assert_eq!(first["more"], true);
    assert_eq!(all.len(), 12);
    assert!(pages > 1);
}

/// Keys outside the prefix a token was issued for are passed over without
/// asking it. An expired token is still told so, not that nothing changed.
#[test]
fn an_expired_token_is_refused_a_diff_with_no_key_of_its_own() {
    let dir = TempDir::new("diff-expired");
    let mut store = empty_store(&dir);
    for gems in ["30", "1030"] {
        store
            .commit(
                MAIN_BRANCH,
                vec![set("player/7/gems", gems)],
                by("ops:events", "halloween reward"),
            )
            .expect("commits");
    }
    let mut expired = session_until(store, SystemTime::now() - HOUR);

    let arguments = json!({"from": "main~1", "to": "main"});
    let (diff, is_error) = call(&mut expired, "diff", arguments);

    assert!(is_error, "{diff}");
    assert!(
        diff.as_str().is_some_and(|t| t.starts_with("refused")),
        "{diff}"
    );
}
