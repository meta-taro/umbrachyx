//! What an agent pays to read a long history and a large diff over MCP:
//! the bytes of each answer, which the agent holds as context, and the
//! time each takes.
//!
//! `cargo run --release --example mcp_paging [-- <commits> <keys>]`
//!
//! Writes `<commits>` commits to one key on `main` and `<keys>` other keys,
//! then changes every one of those keys on a branch, in a fresh log under
//! the temp dir. Calls `history` for the key and `diff` for the branch as
//! an agent would, without a limit, and follows `next` to the last page
//! when the answer has one. The data is synthetic: a player's gems and
//! item counts. Record the machine alongside the output.

use std::time::{Duration, Instant, SystemTime};

use biscuit_auth::KeyPair;
use serde_json::{Value, json};
use umbrachyx::capability::{self, Grant, Operation};
use umbrachyx::log::{Edit, FileStorage};
use umbrachyx::mcp::Session;
use umbrachyx::store::{CommitRequest, MAIN_BRANCH, Provenance, Store, SystemClock};

const DEFAULT_COMMITS: usize = 100_000;
const DEFAULT_KEYS: usize = 100_000;
/// Commits sent together, as a pipelining client sends them.
const GROUP: usize = 64;
/// Keys written by one commit when the branch changes them all.
const KEYS_A_COMMIT: usize = 10_000;
const KEY: &str = "player/42/gems";
const BRANCH: &str = "event";

type FileStore = Store<FileStorage, SystemClock>;
type FileSession = Session<FileStorage, SystemClock>;

fn by(why: &str) -> Provenance {
    Provenance {
        who: "game:shop".to_owned(),
        why: why.to_owned(),
        approved_by: None,
    }
}

fn set(key: String, value: String) -> Edit {
    Edit {
        key: key.into_bytes(),
        value: Some(value.into_bytes()),
    }
}

fn write_history(store: &mut FileStore, commits: usize) {
    let mut written = 0;
    while written < commits {
        let requests = (written..commits.min(written + GROUP))
            .map(|n| CommitRequest {
                branch: MAIN_BRANCH.to_owned(),
                edits: vec![set(KEY.to_owned(), n.to_string())],
                provenance: by("bought a potion"),
                once: None,
            })
            .collect::<Vec<_>>();
        written += requests.len();
        for answer in store.commit_all(requests).expect("writes") {
            answer.expect("commits");
        }
    }
}

fn write_keys(store: &mut FileStore, branch: &str, keys: usize, value: &str) {
    for start in (0..keys).step_by(KEYS_A_COMMIT) {
        let edits = (start..keys.min(start + KEYS_A_COMMIT))
            .map(|n| set(format!("item/{n:06}/count"), format!("{value}{n}")))
            .collect();
        store
            .commit(branch, edits, by("halloween reward"))
            .expect("commits");
    }
}

/// Calls a tool and returns its answer, the answer's size, and the time
/// it took.
fn call(session: &mut FileSession, tool: &str, arguments: &Value) -> (Value, usize, Duration) {
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments},
    })
    .to_string();
    let started = Instant::now();
    let reply = session.handle(&request).expect("a request gets a reply");
    let took = started.elapsed();
    let reply: Value = serde_json::from_str(&reply).expect("replies with JSON");
    let result = &reply["result"];
    assert_eq!(result["isError"], false, "{reply}");
    let text = result["content"][0]["text"].as_str().expect("has text");
    let body = serde_json::from_str(text).expect("the text is JSON");
    (body, text.len(), took)
}

fn count(page: &Value) -> usize {
    page["changes"].as_array().map_or(0, Vec::len)
}

fn ms(took: Duration) -> f64 {
    took.as_secs_f64() * 1000.0
}

/// Follows `next` from the first answer to the last and prints what the
/// first answer and all of them cost.
fn measure(session: &mut FileSession, tool: &str, arguments: &Value) {
    let (mut page, first_bytes, first_took) = call(session, tool, arguments);
    println!(
        "{tool}: first answer {} changes, {first_bytes} bytes, {:.3} ms",
        count(&page),
        ms(first_took)
    );
    let mut bytes = vec![first_bytes];
    let mut times = vec![first_took];
    let mut changes = count(&page);
    while let Some(next) = page["next"].as_str() {
        let mut arguments = arguments.clone();
        arguments["after"] = json!(next);
        let (following, size, took) = call(session, tool, &arguments);
        changes += count(&following);
        bytes.push(size);
        times.push(took);
        page = following;
    }
    let last_took = *times.last().expect("has a page");
    times.sort();
    println!(
        "{tool}: {} answers to read all {changes} changes, {} bytes in all, largest {} bytes; \
         ms an answer: least {:.3}, median {:.3}, most {:.3}, last {:.3}",
        bytes.len(),
        bytes.iter().sum::<usize>(),
        bytes.iter().max().expect("has a page"),
        ms(times[0]),
        ms(times[times.len() / 2]),
        ms(times[times.len() - 1]),
        ms(last_took),
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut number = |default| {
        args.next()
            .and_then(|arg| arg.parse().ok())
            .unwrap_or(default)
    };
    let (commits, keys) = (number(DEFAULT_COMMITS), number(DEFAULT_KEYS));

    let dir = std::env::temp_dir().join(format!("umbrachyx-mcp-paging-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("creates temp dir");
    let storage = FileStorage::open(&dir.join("log")).expect("opens file");
    let mut store = Store::open(storage, SystemClock).expect("opens store");
    write_history(&mut store, commits);
    write_keys(&mut store, MAIN_BRANCH, keys, "");
    store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
    write_keys(&mut store, BRANCH, keys, "1");

    // The key is made here and never leaves the process.
    let root = KeyPair::new();
    let token = capability::issue(
        &root,
        &Grant {
            operations: &[Operation::Read],
            key_prefix: "",
            columns: &["gems", "count"],
            purpose: "bench",
            expires: SystemTime::now() + Duration::from_secs(3600),
            subject: "agent:bench",
            branch: "agent/bench",
        },
    )
    .expect("issues");
    let mut session = Session::new(store, &token, root.public()).expect("starts");

    println!("commits={commits} keys={keys}");
    measure(
        &mut session,
        "history",
        &json!({"key": KEY, "branch": MAIN_BRANCH}),
    );
    measure(
        &mut session,
        "diff",
        &json!({"from": MAIN_BRANCH, "to": BRANCH}),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
