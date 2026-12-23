//! What an agent can ask about itself over MCP: whether the change on its
//! branch was approved or rejected and why (`status`), and what its token
//! allows before it tries (`permissions`). Neither shows it anything of
//! another agent's branch, or a table its token does not reach.
//!
//! Each test makes its own root key and store in a temporary directory.
//! The data is synthetic: players, gems and items.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use biscuit_auth::builder::BlockBuilder;
use biscuit_auth::{Biscuit, KeyPair};
use serde_json::{Value, json};
use umbrachyx::capability::{self, Denied, Grant, Narrowing, Operation};
use umbrachyx::log::{Edit, Engine, FileStorage};
use umbrachyx::mcp::Session;
use umbrachyx::store::{Approved, CommitId, MAIN_BRANCH, Provenance, Store, SystemClock, short};

type FileStore = Store<FileStorage, SystemClock>;
type FileSession = Session<FileStorage, SystemClock>;

const SUBJECT: &str = "agent:support";
const BRANCH: &str = "agent/support";
const OTHER_SUBJECT: &str = "agent:billing";
const OTHER_BRANCH: &str = "agent/billing";
const PURPOSE: &str = "answer ticket 8812";
const REVIEWER: &str = "ops:lead";
const HOUR: Duration = Duration::from_secs(3_600);

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-mcp-view-{}-{name}", std::process::id()));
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

fn open(dir: &TempDir) -> FileStore {
    let storage = FileStorage::open(&dir.0.join("log")).expect("opens file");
    Store::open(storage, SystemClock).expect("opens store")
}

/// Main with two players, written by people before any agent connects.
fn store(dir: &TempDir) -> FileStore {
    let mut store = open(dir);
    store
        .commit(
            MAIN_BRANCH,
            vec![set("player/42/gems", "95"), set("player/7/gems", "30")],
            by("game:onboarding", "starter grant"),
        )
        .expect("commits");
    store
}

/// One commit on `branch`, made from main, as an agent's `commit` makes it.
fn change(store: &mut FileStore, branch: &str, who: &str, key: &str, why: &str) -> CommitId {
    if !store.branches().any(|name| name == branch) {
        store.create_branch(branch, MAIN_BRANCH).expect("branches");
    }
    store
        .commit(branch, vec![set(key, "100")], by(who, why))
        .expect("commits")
}

/// Player 42's gems and items, read and write.
fn grant(expires: SystemTime) -> Grant<'static> {
    Grant {
        operations: &[Operation::Read, Operation::Write],
        key_prefix: "player/42/",
        columns: &["gems", "item"],
        purpose: PURPOSE,
        expires,
        subject: SUBJECT,
        branch: BRANCH,
    }
}

fn session(store: FileStore, expires: SystemTime) -> FileSession {
    let root = KeyPair::new();
    let token = capability::issue(&root, &grant(expires)).expect("issues");
    Session::new(store, &token, root.public()).expect("starts")
}

/// A session whose token was narrowed by its holder before it connected.
fn narrowed_session(store: FileStore, narrowing: &Narrowing<'_>) -> FileSession {
    let root = KeyPair::new();
    let token = capability::issue(&root, &grant(SystemTime::now() + HOUR)).expect("issues");
    let narrowed = capability::narrow(&token, root.public(), narrowing).expect("narrows");
    Session::new(store, &narrowed, root.public()).expect("starts")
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

fn unix(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs()
}

#[test]
fn both_tools_are_listed_and_take_no_arguments() {
    let dir = TempDir::new("list");
    let mut session = session(store(&dir), SystemTime::now() + HOUR);

    let reply = session
        .handle(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)
        .expect("replies");
    let reply: Value = serde_json::from_str(&reply).expect("replies with JSON");

    let tools = reply["result"]["tools"].as_array().expect("lists tools");
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("named"))
        .collect();
    assert_eq!(
        names,
        [
            "get",
            "history",
            "diff",
            "commit",
            "put",
            "status",
            "permissions",
            "reads"
        ]
    );
    // `reads` takes arguments, and answers only a person's token.
    for tool in tools.iter().skip(5).take(2) {
        assert_eq!(
            tool["inputSchema"],
            json!({"type": "object", "properties": {}, "additionalProperties": false})
        );
    }
}

#[test]
fn status_is_none_before_the_agent_writes() {
    let dir = TempDir::new("status-none");
    let mut session = session(store(&dir), SystemTime::now() + HOUR);

    let status = call(&mut session, "status", json!({}));

    assert_eq!(
        status,
        (
            json!({
                "branch": BRANCH,
                "state": "none",
                "waiting": null,
                "decisions": [],
                "decisions_more": false,
            }),
            false
        )
    );
}

#[test]
fn status_shows_the_change_the_agent_committed_as_waiting() {
    let dir = TempDir::new("status-waiting");
    let mut session = session(store(&dir), SystemTime::now() + HOUR);
    let (committed, _) = call(
        &mut session,
        "commit",
        json!({"set": {"player/42/gems": "100", "player/42/item": "shield"}, "why": "refund"}),
    );

    let (status, is_error) = call(&mut session, "status", json!({}));

    assert!(!is_error, "{status}");
    assert_eq!(status["state"], "waiting");
    assert_eq!(status["waiting"]["head"], committed["commit"]);
    assert_eq!(status["waiting"]["why"], "refund");
    assert_eq!(status["waiting"]["keys"], 2);
    assert_eq!(status["waiting"]["conflicts"], false);
    assert_eq!(status["decisions"], json!([]));
}

#[test]
fn status_gives_a_rejection_with_who_decided_and_why() {
    let dir = TempDir::new("status-rejected");
    let mut store = store(&dir);
    let head = change(&mut store, BRANCH, SUBJECT, "player/42/gems", "refund");
    store
        .reject(BRANCH, &head, by(REVIEWER, "over the refund limit"))
        .expect("rejects");
    let mut session = session(store, SystemTime::now() + HOUR);

    let (status, is_error) = call(&mut session, "status", json!({}));

    assert!(!is_error, "{status}");
    assert_eq!(status["state"], "rejected");
    assert_eq!(status["waiting"], Value::Null);
    let decisions = status["decisions"].as_array().expect("lists decisions");
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["decision"], "rejected");
    assert_eq!(decisions[0]["head"], short(&head));
    assert_eq!(decisions[0]["by"], REVIEWER);
    assert_eq!(decisions[0]["why"], "over the refund limit");
    assert_eq!(decisions[0]["commit"], Value::Null);
    assert!(decisions[0]["time_us"].is_u64());
}

#[test]
fn status_gives_an_approval_with_who_decided_and_the_merge() {
    let dir = TempDir::new("status-approved");
    let mut store = store(&dir);
    let head = change(&mut store, BRANCH, SUBJECT, "player/42/gems", "refund");
    let Approved::Commit(merge) = store
        .approve(BRANCH, &head, by(REVIEWER, "matches the ticket"))
        .expect("approves")
    else {
        panic!("nothing conflicts");
    };
    let mut session = session(store, SystemTime::now() + HOUR);

    let (status, is_error) = call(&mut session, "status", json!({}));

    assert!(!is_error, "{status}");
    assert_eq!(status["state"], "approved");
    assert_eq!(status["waiting"], Value::Null);
    assert_eq!(
        status["decisions"][0],
        json!({
            "decision": "approved",
            "head": short(&head),
            "by": REVIEWER,
            "why": "matches the ticket",
            "time_us": status["decisions"][0]["time_us"],
            "commit": short(&merge),
        })
    );
}

/// The agent moved on, was rejected, and wrote again: the new commit
/// waits, and the earlier rejection is still there to read.
#[test]
fn a_commit_after_a_rejection_waits_and_the_rejection_stays() {
    let dir = TempDir::new("status-again");
    let mut store = store(&dir);
    let first = change(&mut store, BRANCH, SUBJECT, "player/42/gems", "refund");
    store
        .reject(BRANCH, &first, by(REVIEWER, "over the refund limit"))
        .expect("rejects");
    let mut session = session(store, SystemTime::now() + HOUR);
    let (committed, _) = call(
        &mut session,
        "commit",
        json!({"set": {"player/42/gems": "98"}, "why": "smaller refund"}),
    );

    let (status, is_error) = call(&mut session, "status", json!({}));

    assert!(!is_error, "{status}");
    assert_eq!(status["state"], "waiting");
    assert_eq!(status["waiting"]["head"], committed["commit"]);
    assert_eq!(status["decisions"][0]["decision"], "rejected");
    assert_eq!(status["decisions"][0]["head"], short(&first));
}

/// Another agent's branch waits and was rejected before. This agent's
/// `status` says nothing of either, and cannot be pointed at that branch.
#[test]
fn status_shows_nothing_of_another_agents_branch() {
    let dir = TempDir::new("status-other");
    let mut store = store(&dir);
    let rejected = change(
        &mut store,
        OTHER_BRANCH,
        OTHER_SUBJECT,
        "player/7/gems",
        "chargeback for card ending 0000",
    );
    store
        .reject(OTHER_BRANCH, &rejected, by(REVIEWER, "wrong player"))
        .expect("rejects");
    change(
        &mut store,
        OTHER_BRANCH,
        OTHER_SUBJECT,
        "player/7/gems",
        "second try",
    );
    let mut session = session(store, SystemTime::now() + HOUR);

    let own = call(&mut session, "status", json!({}));
    let (pointed, is_error) = call(&mut session, "status", json!({"branch": OTHER_BRANCH}));

    assert_eq!(own.0["state"], "none");
    assert_eq!(own.0["waiting"], Value::Null);
    assert_eq!(own.0["decisions"], json!([]));
    assert!(is_error, "{pointed}");
    let pointed = pointed.as_str().expect("says why");
    assert!(pointed.contains("takes no \"branch\""), "{pointed}");
    for secret in ["wrong player", "chargeback", "second try", OTHER_SUBJECT] {
        assert!(!own.0.to_string().contains(secret), "{secret} in {}", own.0);
        assert!(!pointed.contains(secret), "{secret} in {pointed}");
    }
}

#[test]
fn an_expired_token_is_refused_its_status() {
    let dir = TempDir::new("status-expired");
    let mut store = store(&dir);
    let head = change(&mut store, BRANCH, SUBJECT, "player/42/gems", "refund");
    store
        .reject(BRANCH, &head, by(REVIEWER, "over the refund limit"))
        .expect("rejects");
    let mut session = session(store, SystemTime::now() - HOUR);

    let status = call(&mut session, "status", json!({}));

    assert_eq!(
        status,
        (Value::String(format!("refused: {}", Denied::Expired)), true)
    );
}

#[test]
fn permissions_read_the_grant_back() {
    let dir = TempDir::new("permissions");
    let expires = SystemTime::now() + HOUR;
    let mut session = session(store(&dir), expires);

    let (permissions, is_error) = call(&mut session, "permissions", json!({}));

    assert!(!is_error, "{permissions}");
    let left = permissions["expires_in_seconds"].as_u64().expect("counts");
    assert!((3_590..=3_600).contains(&left), "{left}");
    assert_eq!(
        permissions,
        json!({
            "subject": SUBJECT,
            "purpose": PURPOSE,
            "writes_to": BRANCH,
            "read": true,
            "write": true,
            "approve": false,
            "key_prefix": "player/42/",
            "columns": ["gems", "item"],
            "expires_unix": unix(expires),
            "expires_in_seconds": left,
            "expired": false,
            "other_checks": 0,
            "tables": [],
        })
    );
}

/// What a holder took away before handing the token on is taken away
/// from the answer too.
#[test]
fn permissions_follow_a_narrowing() {
    let dir = TempDir::new("permissions-narrowed");
    let sooner = SystemTime::now() + HOUR / 2;
    let narrowing = Narrowing {
        operation: Some(Operation::Read),
        key_prefix: Some("player/42/item"),
        column: Some("item"),
        expires: Some(sooner),
    };
    let mut session = narrowed_session(store(&dir), &narrowing);

    let (permissions, is_error) = call(&mut session, "permissions", json!({}));

    assert!(!is_error, "{permissions}");
    assert_eq!(permissions["read"], true);
    assert_eq!(permissions["write"], false);
    assert_eq!(permissions["key_prefix"], "player/42/item");
    assert_eq!(permissions["columns"], json!(["item"]));
    assert_eq!(permissions["expires_unix"], unix(sooner));
    assert_eq!(permissions["other_checks"], 0);
}

/// Narrowed to keys the issuer never granted, the token allows no key,
/// and the answer says so instead of naming the wider grant.
#[test]
fn a_narrowing_that_leaves_no_key_says_so() {
    let dir = TempDir::new("permissions-nothing");
    let narrowing = Narrowing {
        key_prefix: Some("player/7/"),
        column: Some("email"),
        ..Narrowing::default()
    };
    let mut session = narrowed_session(store(&dir), &narrowing);

    let (permissions, is_error) = call(&mut session, "permissions", json!({}));
    let refused = call(&mut session, "get", json!({"key": "player/7/gems"}));

    assert!(!is_error, "{permissions}");
    assert_eq!(permissions["key_prefix"], Value::Null);
    assert_eq!(permissions["columns"], json!([]));
    assert!(refused.1, "the token reads no key of player 7");
}

/// A token is told it expired, which is why its calls are refused, and
/// nothing about the store.
#[test]
fn an_expired_token_is_told_so_and_no_table() {
    let dir = TempDir::new("permissions-expired");
    let mut store = open(&dir);
    store
        .declare_table(b"player", Engine::Plain, by("ops", "sessions need no past"))
        .expect("declares");
    let mut session = session(store, SystemTime::now() - HOUR);

    let (permissions, is_error) = call(&mut session, "permissions", json!({}));

    assert!(!is_error, "{permissions}");
    assert_eq!(permissions["expired"], true);
    assert_eq!(permissions["expires_in_seconds"], 0);
    assert_eq!(permissions["tables"], json!([]));
}

/// Declared tables are named with how they are written, but only those
/// the token reaches: `session` is outside `player/42/`.
#[test]
fn permissions_name_only_the_tables_the_token_reaches() {
    let dir = TempDir::new("permissions-tables");
    let mut store = open(&dir);
    for (table, engine) in [
        ("player", Engine::Plain),
        ("session", Engine::PlainAsync),
        ("shop", Engine::Latest),
    ] {
        store
            .declare_table(table.as_bytes(), engine, by("ops", "declared"))
            .expect("declares");
    }
    let mut session = session(store, SystemTime::now() + HOUR);

    let (permissions, is_error) = call(&mut session, "permissions", json!({}));

    assert!(!is_error, "{permissions}");
    assert_eq!(
        permissions["tables"],
        json!([{"table": "player", "engine": "plain", "write_with": "put"}])
    );
    assert!(!permissions.to_string().contains("session"));
    assert!(!permissions.to_string().contains("shop"));
}

/// A table that keeps latest values is still written with `commit`.
#[test]
fn a_latest_table_is_written_with_commit() {
    let dir = TempDir::new("permissions-latest");
    let mut store = open(&dir);
    store
        .declare_table(b"player", Engine::Latest, by("ops", "hot table"))
        .expect("declares");
    let mut session = session(store, SystemTime::now() + HOUR);

    let (permissions, _) = call(&mut session, "permissions", json!({}));

    assert_eq!(
        permissions["tables"],
        json!([{"table": "player", "engine": "latest", "write_with": "commit"}])
    );
}

/// A holder can append any check biscuit allows, not only the ones
/// `narrow` writes. One this tool cannot put into words is counted, so
/// the answer never claims to be the whole of what limits the token.
#[test]
fn a_check_the_answer_cannot_describe_is_counted() {
    let dir = TempDir::new("permissions-other");
    let root = KeyPair::new();
    let token = capability::issue(&root, &grant(SystemTime::now() + HOUR)).expect("issues");
    let block = BlockBuilder::new()
        .code(r#"check if key($k), $k.ends_with("gems");"#)
        .expect("reads the check");
    let appended = Biscuit::from(&token, root.public())
        .expect("reads the token")
        .append(block)
        .expect("appends")
        .to_vec()
        .expect("writes the token");
    let mut session = Session::new(store(&dir), &appended, root.public()).expect("starts");

    let (permissions, is_error) = call(&mut session, "permissions", json!({}));

    assert!(!is_error, "{permissions}");
    assert_eq!(permissions["other_checks"], 1);
    assert_eq!(permissions["key_prefix"], "player/42/");
}

#[test]
fn permissions_take_no_arguments() {
    let dir = TempDir::new("permissions-arguments");
    let mut session = session(store(&dir), SystemTime::now() + HOUR);

    let (answer, is_error) = call(
        &mut session,
        "permissions",
        json!({"subject": OTHER_SUBJECT}),
    );

    assert!(is_error, "{answer}");
    assert!(
        answer
            .as_str()
            .expect("says why")
            .contains("takes no \"subject\""),
        "{answer}"
    );
}
