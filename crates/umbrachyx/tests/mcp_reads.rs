//! Reads in an MCP session are recorded under the token's holder, written
//! once each reply is out, and the `reads` tool answers who read what to
//! a token that may approve every key, and to no other.
//!
//! The data is synthetic: players, gems and items.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use biscuit_auth::KeyPair;
use serde_json::{Value, json};
use umbrachyx::capability::{self, Grant, Operation};
use umbrachyx::log::{Edit, Engine, FileStorage};
use umbrachyx::mcp::Session;
use umbrachyx::store::{MAIN_BRANCH, Provenance, Store, SystemClock};

type FileStore = Store<FileStorage, SystemClock>;
type FileSession = Session<FileStorage, SystemClock>;

const AGENT: &str = "agent:support";
const BRANCH: &str = "agent/support";
const HOUR: Duration = Duration::from_secs(3_600);
const NOT_AN_APPROVER: &str =
    "refused: only a token that may approve every key may ask who read what";

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-mcp-reads-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join("log")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> FileStore {
    Store::open(FileStorage::open(path).expect("opens file"), SystemClock).expect("opens store")
}

fn seeded(dir: &TempDir) -> FileStore {
    let mut store = open(&dir.log());
    store
        .commit(
            MAIN_BRANCH,
            vec![
                Edit {
                    key: b"player/42/gems".to_vec(),
                    value: Some(b"a hundred and twenty".to_vec()),
                },
                Edit {
                    key: b"player/7/gems".to_vec(),
                    value: Some(b"30".to_vec()),
                },
            ],
            Provenance {
                who: "game:onboarding".to_owned(),
                why: "starter grant".to_owned(),
                approved_by: None,
            },
        )
        .expect("commits");
    store
}

fn token(root: &KeyPair, operations: &[Operation], prefix: &str, subject: &str) -> Vec<u8> {
    capability::issue(
        root,
        &Grant {
            operations,
            key_prefix: prefix,
            columns: &["gems"],
            purpose: "answer ticket 8812",
            expires: SystemTime::now() + HOUR,
            subject,
            branch: BRANCH,
        },
    )
    .expect("issues")
}

fn agent(root: &KeyPair) -> Vec<u8> {
    token(
        root,
        &[Operation::Read, Operation::Write],
        "player/42/",
        AGENT,
    )
}

fn approver(root: &KeyPair, prefix: &str) -> Vec<u8> {
    token(
        root,
        &[Operation::Read, Operation::Approve],
        prefix,
        "person:lead",
    )
}

fn request(tool: &str, arguments: Value) -> String {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
           "params": {"name": tool, "arguments": arguments}})
    .to_string()
}

/// Calls a tool and returns its text, parsed if it is JSON, and whether
/// it is an error.
fn call(session: &mut FileSession, tool: &str, arguments: Value) -> (Value, bool) {
    let reply = session.handle(&request(tool, arguments)).expect("a reply");
    let reply: Value = serde_json::from_str(&reply).expect("JSON");
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("has text");
    let body = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()));
    (body, result["isError"].as_bool().unwrap_or(false))
}

/// Serves `requests` as the agent's host would send them, then ends.
fn serve(session: &mut FileSession, requests: &[String]) {
    let input = requests.join("\n") + "\n";
    let mut output = Vec::new();
    session
        .serve(BufReader::new(input.as_bytes()), &mut output)
        .expect("serves");
}

/// Each read as (who, operation, at, key, listed).
fn reads_of(answer: &Value) -> Vec<(String, String, String, String, Option<u64>)> {
    answer["reads"]
        .as_array()
        .expect("a list of reads")
        .iter()
        .map(|read| {
            (
                read["who"].as_str().expect("who").to_owned(),
                read["operation"].as_str().expect("operation").to_owned(),
                read["at"].as_str().expect("at").to_owned(),
                read["key"].as_str().expect("a text key").to_owned(),
                read["listed"].as_u64(),
            )
        })
        .collect()
}

fn read(
    operation: &str,
    at: &str,
    key: &str,
    listed: Option<u64>,
) -> (String, String, String, String, Option<u64>) {
    (
        AGENT.to_owned(),
        operation.to_owned(),
        at.to_owned(),
        key.to_owned(),
        listed,
    )
}

#[test]
fn an_agents_reads_are_in_the_log_once_answered_and_the_approver_is_told_them() {
    let dir = TempDir::new("recorded");
    let root = KeyPair::new();
    let mut session = Session::new(seeded(&dir), &agent(&root), root.public()).expect("starts");
    serve(
        &mut session,
        &[
            request("get", json!({"key": "player/42/gems"})),
            request("history", json!({"key": "player/42/gems"})),
            request("diff", json!({"from": MAIN_BRANCH, "to": MAIN_BRANCH})),
            // Refused before the key is looked at: nothing was read, and
            // the attempt is recorded, marked refused.
            request("get", json!({"key": "player/7/gems"})),
        ],
    );
    // As a crash would leave it once the replies were out.
    drop(session);

    let store = open(&dir.log());
    assert_eq!(store.reads().len(), 4);
    let mut person = Session::new(store, &approver(&root, ""), root.public()).expect("starts");
    let (answer, is_error) = call(&mut person, "reads", json!({"holder": AGENT}));

    assert!(!is_error, "{answer}");
    assert_eq!(
        reads_of(&answer),
        [
            read("get", MAIN_BRANCH, "player/42/gems", None),
            read("history", MAIN_BRANCH, "player/42/gems", None),
            read("diff", MAIN_BRANCH, "", Some(0)),
            read("get", MAIN_BRANCH, "player/7/gems", None),
        ]
    );
    assert_eq!(answer["reads"][2]["to"], MAIN_BRANCH);
    assert_eq!(answer["reads"][3]["refused"], true);
    assert!(
        !answer.to_string().contains("a hundred and twenty"),
        "no value is recorded"
    );
    let (by_key, _) = call(&mut person, "reads", json!({"key": "player/42/gems"}));
    assert_eq!(reads_of(&by_key).len(), 3, "the diff may have returned it");
}

#[test]
fn only_a_token_that_may_approve_every_key_is_told() {
    let dir = TempDir::new("refused");
    let root = KeyPair::new();
    for token in [agent(&root), approver(&root, "player/")] {
        let store = seeded(&dir);
        let mut session = Session::new(store, &token, root.public()).expect("starts");
        for asked in [json!({"holder": AGENT}), json!({"key": "player/42/gems"})] {
            assert_eq!(
                call(&mut session, "reads", asked),
                (Value::String(NOT_AN_APPROVER.to_owned()), true)
            );
        }
        drop(session);
    }
}

#[test]
fn the_reads_tool_is_listed_and_takes_key_or_holder() {
    let dir = TempDir::new("arguments");
    let root = KeyPair::new();
    let mut session =
        Session::new(seeded(&dir), &approver(&root, ""), root.public()).expect("starts");

    let listed = session
        .handle(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .expect("a reply");
    let both = call(&mut session, "reads", json!({"key": "a", "holder": "b"}));
    let neither = call(&mut session, "reads", json!({}));

    assert!(listed.contains(r#""name":"reads""#));
    assert!(both.1 && neither.1);
}

/// Every tool the session lists, called so that it reads, leaves one
/// record: a read under the token is never answered unrecorded. A tool
/// added belongs in `calls`, or this fails.
#[test]
fn every_tool_that_reads_is_recorded() {
    let dir = TempDir::new("every-tool");
    let root = KeyPair::new();
    let mut store = seeded(&dir);
    store
        .declare_table(b"cache", Engine::Plain, by_ops())
        .expect("declares");
    let token = token(&root, &[Operation::Read, Operation::Write], "", AGENT);
    let mut session = Session::new(store, &token, root.public()).expect("starts");
    let calls: [(&str, Value, &str); 8] = [
        ("get", json!({"key": "player/42/gems"}), "get"),
        ("history", json!({"key": "player/42/gems"}), "history"),
        (
            "diff",
            json!({"from": MAIN_BRANCH, "to": MAIN_BRANCH}),
            "diff",
        ),
        (
            "commit",
            json!({"set": {"player/42/gems": "1"}, "why": "refund",
                   "only_if": {"key": "player/42/gems", "value": "a hundred and twenty"}}),
            "commit",
        ),
        (
            "put",
            json!({"set": {"cache/1/gems": "1"}, "only_if": {"key": "cache/1/gems", "absent": true}}),
            "put",
        ),
        ("status", json!({}), "status"),
        ("permissions", json!({}), "permissions"),
        ("reads", json!({"holder": AGENT}), "reads holder"),
    ];
    let listed = session
        .handle(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .expect("a reply");
    let listed: Value = serde_json::from_str(&listed).expect("JSON");
    for tool in listed["result"]["tools"].as_array().expect("tools") {
        let name = tool["name"].as_str().expect("named");
        assert!(
            calls.iter().any(|(called, ..)| *called == name),
            "{name} is not called"
        );
    }
    let requests: Vec<String> = calls
        .iter()
        .map(|(tool, arguments, _)| request(tool, arguments.clone()))
        .collect();

    serve(&mut session, &requests);
    drop(session);

    let operations: Vec<String> = open(&dir.log())
        .reads()
        .all()
        .expect("reads back")
        .into_iter()
        .map(|read| read.operation)
        .collect();
    let expected: Vec<&str> = calls.iter().map(|(_, _, operation)| *operation).collect();
    assert_eq!(operations, expected);
}

fn by_ops() -> Provenance {
    Provenance {
        who: "ops".to_owned(),
        why: "tables".to_owned(),
        approved_by: None,
    }
}
