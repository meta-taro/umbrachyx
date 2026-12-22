//! The MCP `commit` tool's `once`: an agent whose call timed out calls
//! again with the same `once`, and is answered with the first commit,
//! nothing written twice.
//!
//! The data is synthetic: players and their gems.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use biscuit_auth::KeyPair;
use serde_json::{Value, json};
use umbrachyx::capability::{self, Grant, Operation};
use umbrachyx::log::FileStorage;
use umbrachyx::mcp::Session;
use umbrachyx::store::{Store, SystemClock};

const BRANCH: &str = "agent/support";
const ONCE: &str = "7d1e2f3a-0b4c-4d5e-8f60-718293a4b5c6";
const HOUR: Duration = Duration::from_secs(3_600);

type FileSession = Session<FileStorage, SystemClock>;

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-mcp-once-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn store(&self) -> Store<FileStorage, SystemClock> {
        let storage = FileStorage::open(&self.0.join("log")).expect("opens file");
        Store::open(storage, SystemClock).expect("opens store")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A session for `subject`, writing to `BRANCH`, with a root of its own.
fn session(dir: &TempDir, subject: &'static str) -> FileSession {
    let root = KeyPair::new();
    let grant = Grant {
        operations: &[Operation::Read, Operation::Write],
        key_prefix: "player/42/",
        columns: &["gems"],
        purpose: "answer ticket 8812",
        expires: SystemTime::now() + HOUR,
        subject,
        branch: BRANCH,
    };
    let token = capability::issue(&root, &grant).expect("issues");
    Session::new(dir.store(), &token, root.public()).expect("starts")
}

/// Calls a tool and returns its text, as JSON if it is, and whether it
/// is an error.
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

fn refund(gems: &str) -> Value {
    json!({"set": {"player/42/gems": gems}, "why": "refund for ticket 8812", "once": ONCE})
}

fn commits(session: &mut FileSession) -> usize {
    let (history, is_error) = call(session, "history", json!({"key": "player/42/gems"}));
    assert!(!is_error, "{history}");
    history["changes"].as_array().expect("lists changes").len()
}

#[test]
fn a_commit_sent_again_with_its_once_is_answered_with_the_first_commit() {
    let dir = TempDir::new("resend");
    let mut session = session(&dir, "agent:support");

    let (first, first_is_error) = call(&mut session, "commit", refund("100"));
    let (again, again_is_error) = call(&mut session, "commit", refund("100"));

    assert!(!first_is_error, "{first}");
    assert!(!again_is_error, "{again}");
    assert_eq!(first["already_written"], false);
    assert_eq!(again["already_written"], true);
    assert_eq!(again["commit"], first["commit"]);
    assert_eq!(again["branch"], BRANCH);
    assert_eq!(commits(&mut session), 1);
}

#[test]
fn a_commit_sent_again_after_the_session_restarts_is_answered_with_the_first() {
    let dir = TempDir::new("restart");
    let first = {
        let mut session = session(&dir, "agent:support");
        call(&mut session, "commit", refund("100")).0
    };

    let mut session = session(&dir, "agent:support");
    let (again, is_error) = call(&mut session, "commit", refund("100"));

    assert!(!is_error, "{again}");
    assert_eq!(again["already_written"], true);
    assert_eq!(again["commit"], first["commit"]);
    assert_eq!(commits(&mut session), 1);
}

#[test]
fn another_write_under_the_same_once_is_refused() {
    let dir = TempDir::new("reused");
    let mut session = session(&dir, "agent:support");
    call(&mut session, "commit", refund("100"));

    let (refused, is_error) = call(&mut session, "commit", refund("999"));
    let (value, _) = call(&mut session, "get", json!({"key": "player/42/gems"}));

    assert!(is_error);
    assert_eq!(
        refused,
        Value::String("`once` was already used for a different write".to_owned())
    );
    assert_eq!(value["value"], "100");
    assert_eq!(commits(&mut session), 1);
}

#[test]
fn the_same_once_from_another_agent_is_its_own_write() {
    let dir = TempDir::new("agents");
    let (support, _) = call(&mut session(&dir, "agent:support"), "commit", refund("100"));

    let mut other = session(&dir, "agent:billing");
    let (billing, is_error) = call(&mut other, "commit", refund("100"));

    assert!(!is_error, "{billing}");
    assert_eq!(billing["already_written"], false);
    assert_ne!(billing["commit"], support["commit"]);
    assert_eq!(commits(&mut other), 2);
}

#[test]
fn a_once_that_is_not_short_visible_text_is_refused_before_anything_is_written() {
    let dir = TempDir::new("bad");
    let mut session = session(&dir, "agent:support");
    let too_long = "x".repeat(129);

    for bad in [json!(""), json!("two words"), json!(too_long), json!(7)] {
        let mut arguments = refund("100");
        arguments["once"] = bad.clone();
        let (refused, is_error) = call(&mut session, "commit", arguments);
        assert!(is_error, "{bad}: {refused}");
        assert!(
            refused.as_str().is_some_and(|text| text.contains("once")),
            "{bad}: {refused}"
        );
    }
    let (value, _) = call(&mut session, "get", json!({"key": "player/42/gems"}));
    assert_eq!(value["branch"], "main", "no branch was made");
    assert_eq!(value["value"], Value::Null);
}

#[test]
fn the_commit_tool_lists_once() {
    let dir = TempDir::new("schema");
    let mut session = session(&dir, "agent:support");
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});

    let reply = session.handle(&request.to_string()).expect("replies");
    let reply: Value = serde_json::from_str(&reply).expect("JSON");
    let commit = reply["result"]["tools"]
        .as_array()
        .expect("lists tools")
        .iter()
        .find(|tool| tool["name"] == "commit")
        .expect("has commit")
        .clone();

    let once = &commit["inputSchema"]["properties"]["once"];
    assert_eq!(once["type"], "string");
    assert_eq!(once["maxLength"], 128);
}
