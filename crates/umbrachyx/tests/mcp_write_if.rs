//! `only_if` on the MCP tools that write: a commit or a put made only if
//! a key still holds the value the agent read. A refusal writes nothing,
//! says so, and names the key and what it holds now, which the agent's
//! token must be allowed to read.
//!
//! Each test makes its own root key and store in a temporary directory.
//! The data is synthetic: players, gems and items.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use biscuit_auth::KeyPair;
use serde_json::{Value, json};
use umbrachyx::capability::{self, Denied, Grant, Narrowing, Operation};
use umbrachyx::keys::{FileKeyStorage, KeyStorage, Keys};
use umbrachyx::log::{Edit, Engine, FileStorage};
use umbrachyx::mcp::Session;
use umbrachyx::store::{MAIN_BRANCH, Provenance, Store, SystemClock};

type FileStore = Store<FileStorage, SystemClock>;
type FileSession = Session<FileStorage, SystemClock>;

const BRANCH: &str = "agent/support";
const HOUR: Duration = Duration::from_secs(3_600);
const GEMS: &str = "player/42/gems";

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "umbrachyx-mcp-write-if-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join("log")
    }

    /// How many bytes the log holds: a refused write adds none.
    fn log_len(&self) -> u64 {
        std::fs::metadata(self.log()).expect("the log exists").len()
    }

    /// The store as a restart finds it.
    fn reopened(&self) -> FileStore {
        let storage = FileStorage::open(&self.log()).expect("opens file");
        Store::open(storage, SystemClock).expect("opens store")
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

/// Main with two players, in a table that keeps its history.
fn store(dir: &TempDir) -> FileStore {
    let storage = FileStorage::open(&dir.log()).expect("opens file");
    let mut store = Store::open(storage, SystemClock).expect("opens store");
    let edits = vec![
        set(GEMS, "95"),
        set("player/42/item", "sword"),
        set("player/42/email", "p42@example.test"),
        set("player/7/gems", "30"),
    ];
    store
        .commit(MAIN_BRANCH, edits, by("game:onboarding", "starter grant"))
        .expect("commits");
    store
}

/// The same players in a table that keeps no history, and a shop that
/// keeps its own.
fn plain_store(dir: &TempDir) -> FileStore {
    let storage = FileStorage::open(&dir.log()).expect("opens file");
    let mut store = Store::open(storage, SystemClock).expect("opens store");
    store
        .declare_table(b"player", Engine::Plain, by("ops", "sessions need no past"))
        .expect("declares");
    store
        .put(vec![
            set(GEMS, "95"),
            set("player/42/email", "p42@example.test"),
            set("player/7/gems", "30"),
        ])
        .expect("puts");
    store
}

/// Player 42's gems and items, read and write, for an hour.
fn token(root: &KeyPair) -> Vec<u8> {
    let grant = Grant {
        operations: &[Operation::Read, Operation::Write],
        key_prefix: "player/42/",
        columns: &["gems", "item"],
        purpose: "answer ticket 8812",
        expires: SystemTime::now() + HOUR,
        subject: "agent:support",
        branch: BRANCH,
    };
    capability::issue(root, &grant).expect("issues")
}

fn session(store: FileStore) -> FileSession {
    let root = KeyPair::new();
    Session::new(store, &token(&root), root.public()).expect("starts")
}

/// A session whose token may write what [`token`] names and read nothing.
fn write_only_session(store: FileStore) -> FileSession {
    let root = KeyPair::new();
    let narrowing = Narrowing {
        operation: Some(Operation::Write),
        ..Narrowing::default()
    };
    let narrowed = capability::narrow(&token(&root), root.public(), &narrowing).expect("narrows");
    Session::new(store, &narrowed, root.public()).expect("starts")
}

fn ask(session: &mut FileSession, method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let reply = session
        .handle(&request.to_string())
        .expect("a request gets a reply");
    serde_json::from_str(&reply).expect("replies with JSON")
}

/// Calls a tool and returns its text and whether it is an error.
fn call(session: &mut FileSession, tool: &str, arguments: Value) -> (Value, bool) {
    let params = json!({"name": tool, "arguments": arguments});
    let reply = ask(session, "tools/call", params);
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("has text");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let body = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()));
    (body, is_error)
}

/// The text of a refusal, or a panic if the call was not refused.
fn refusal(session: &mut FileSession, tool: &str, arguments: Value) -> String {
    let (body, is_error) = call(session, tool, arguments);
    assert!(is_error, "expected a refusal, not {body}");
    body.as_str().expect("a refusal is text").to_owned()
}

fn value_of(session: &mut FileSession, key: &str) -> Value {
    call(session, "get", json!({"key": key})).0["value"].clone()
}

fn only_if(key: &str, value: &str) -> Value {
    json!({"key": key, "value": value})
}

#[test]
fn both_writing_tools_list_only_if() {
    let dir = TempDir::new("list");
    let mut session = session(store(&dir));

    let tools = ask(&mut session, "tools/list", json!({}))["result"]["tools"].clone();

    for name in ["commit", "put"] {
        let tool = tools
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == name)
            .expect("the tool is listed");
        let schema = &tool["inputSchema"]["properties"]["only_if"];
        assert_eq!(schema["required"], json!(["key", "value"]), "{name}");
        assert_eq!(schema["properties"]["key"]["type"], "string", "{name}");
        assert_eq!(schema["properties"]["value"]["type"], "string", "{name}");
    }
}

/// The agent's branch is not made yet, so its first commit is compared
/// with what main holds, which is what the branch will start from.
#[test]
fn a_first_commit_is_written_if_main_holds_what_was_expected() {
    let dir = TempDir::new("commit-first");
    let mut session = session(store(&dir));

    let (written, is_error) = call(
        &mut session,
        "commit",
        json!({"set": {GEMS: "100"}, "why": "refund", "only_if": only_if(GEMS, "95")}),
    );

    assert!(!is_error, "{written}");
    assert_eq!(written["branch"], BRANCH);
    assert_eq!(value_of(&mut session, GEMS), "100");
    drop(session);
    assert_eq!(
        dir.reopened().get(BRANCH, GEMS.as_bytes()).as_deref(),
        Some(b"100".as_slice())
    );
}

#[test]
fn a_first_commit_that_expected_another_value_makes_no_branch() {
    let dir = TempDir::new("commit-first-refused");
    let mut session = session(store(&dir));
    let before = dir.log_len();

    let refused = refusal(
        &mut session,
        "commit",
        json!({"set": {GEMS: "100"}, "why": "refund", "only_if": only_if(GEMS, "120")}),
    );

    assert_eq!(
        refused,
        "nothing was written: \"player/42/gems\" holds \"95\" on main, not the value only_if \
         expected. Read it again and retry from what it holds."
    );
    assert_eq!(dir.log_len(), before, "a refusal adds nothing to the log");
    drop(session);
    assert_eq!(dir.reopened().branches().collect::<Vec<_>>(), [MAIN_BRANCH]);
}

/// Once the branch exists, the comparison is with the branch, where the
/// commit goes: main still holds 95, and expecting that is refused.
#[test]
fn a_later_commit_is_compared_with_the_agents_branch() {
    let dir = TempDir::new("commit-later");
    let mut session = session(store(&dir));
    let first = call(
        &mut session,
        "commit",
        json!({"set": {GEMS: "100"}, "why": "refund"}),
    );
    assert!(!first.1, "{first:?}");
    let before = dir.log_len();

    let refused = refusal(
        &mut session,
        "commit",
        json!({"set": {GEMS: "70", "player/42/item": "bow"}, "why": "trade", "only_if": only_if(GEMS, "95")}),
    );

    assert_eq!(
        refused,
        "nothing was written: \"player/42/gems\" holds \"100\" on agent/support, not the value \
         only_if expected. Read it again and retry from what it holds."
    );
    assert_eq!(dir.log_len(), before, "a refusal adds nothing to the log");
    assert_eq!(value_of(&mut session, GEMS), "100");
    assert_eq!(
        value_of(&mut session, "player/42/item"),
        "sword",
        "no key of a refused commit is written"
    );

    let (retried, is_error) = call(
        &mut session,
        "commit",
        json!({"set": {GEMS: "70"}, "why": "trade", "only_if": only_if(GEMS, "100")}),
    );
    assert!(!is_error, "{retried}");
    assert_eq!(value_of(&mut session, GEMS), "70");
    assert!(dir.log_len() > before);
}

/// The key compared need not be one the commit writes, and a key that
/// holds nothing equals no value.
#[test]
fn a_commit_can_expect_a_key_it_does_not_write_and_nothing_equals_no_value() {
    let dir = TempDir::new("commit-other-key");
    let mut session = session(store(&dir));

    let (written, is_error) = call(
        &mut session,
        "commit",
        json!({"set": {GEMS: "100"}, "why": "refund", "only_if": only_if("player/42/item", "sword")}),
    );
    assert!(!is_error, "{written}");
    let removed = call(
        &mut session,
        "commit",
        json!({"remove": ["player/42/item"], "why": "sold"}),
    );
    assert!(!removed.1, "{removed:?}");
    let before = dir.log_len();

    let refused = refusal(
        &mut session,
        "commit",
        json!({"set": {GEMS: "1"}, "why": "again", "only_if": only_if("player/42/item", "")}),
    );

    assert_eq!(
        refused,
        "nothing was written: \"player/42/item\" holds nothing on agent/support, not the value \
         only_if expected. Read it again and retry from what it holds."
    );
    assert_eq!(dir.log_len(), before);
    assert_eq!(value_of(&mut session, GEMS), "100");
}

#[test]
fn a_put_is_written_only_if_the_key_holds_what_was_expected() {
    let dir = TempDir::new("put");
    let mut session = session(plain_store(&dir));

    let (written, is_error) = call(
        &mut session,
        "put",
        json!({"set": {GEMS: "100"}, "only_if": only_if(GEMS, "95")}),
    );
    assert!(!is_error, "{written}");
    assert_eq!(written["written"], 1);
    let before = dir.log_len();

    let refused = refusal(
        &mut session,
        "put",
        json!({"set": {GEMS: "70", "player/42/item": "bow"}, "only_if": only_if(GEMS, "95")}),
    );
    let absent = refusal(
        &mut session,
        "put",
        json!({"set": {"player/42/item": "bow"}, "only_if": only_if("player/42/item", "sword")}),
    );

    assert_eq!(
        refused,
        "nothing was written: \"player/42/gems\" holds \"100\", not the value only_if expected. \
         Read it again and retry from what it holds."
    );
    assert_eq!(
        absent,
        "nothing was written: \"player/42/item\" holds nothing, not the value only_if expected. \
         Read it again and retry from what it holds."
    );
    assert_eq!(dir.log_len(), before, "a refusal adds nothing to the log");
    assert_eq!(value_of(&mut session, GEMS), "100");
    assert_eq!(value_of(&mut session, "player/42/item"), Value::Null);
    drop(session);
    let reopened = dir.reopened();
    assert_eq!(
        reopened.get(MAIN_BRANCH, GEMS.as_bytes()).as_deref(),
        Some(b"100".as_slice())
    );
    assert_eq!(
        reopened.branches().collect::<Vec<_>>(),
        [MAIN_BRANCH],
        "a put makes no branch"
    );
}

/// A put compares keys where it writes them: in tables without history.
#[test]
fn a_put_cannot_expect_a_key_of_a_table_that_keeps_its_history() {
    let dir = TempDir::new("put-kind");
    let root = KeyPair::new();
    let grant = Grant {
        operations: &[Operation::Read, Operation::Write],
        key_prefix: "",
        columns: &["gems", "price"],
        purpose: "restock",
        expires: SystemTime::now() + HOUR,
        subject: "agent:shop",
        branch: BRANCH,
    };
    let token = capability::issue(&root, &grant).expect("issues");
    let mut store = plain_store(&dir);
    store
        .commit(
            MAIN_BRANCH,
            vec![set("shop/1/price", "10")],
            by("ops", "opening"),
        )
        .expect("commits");
    let mut session = Session::new(store, &token, root.public()).expect("starts");
    let before = dir.log_len();

    let refused = refusal(
        &mut session,
        "put",
        json!({"set": {GEMS: "1"}, "only_if": only_if("shop/1/price", "10")}),
    );

    assert!(refused.contains("\"shop/1/price\""), "{refused}");
    assert!(refused.contains("keeps its history"), "{refused}");
    assert_eq!(dir.log_len(), before);
    assert_eq!(value_of(&mut session, GEMS), "95");
}

/// The comparison would tell the agent whether the key holds a value,
/// and the refusal what it holds: both are reads. A key the token cannot
/// read is refused as `get` refuses it, the same whether the guess was
/// right or wrong, and its value is not in the answer.
#[test]
fn only_if_on_a_key_the_token_cannot_read_is_refused_without_its_value() {
    let dir = TempDir::new("unreadable");
    let mut session = session(store(&dir));
    let before = dir.log_len();
    let denied = format!("refused: {}", Denied::OutOfScope);

    for (key, held) in [
        ("player/7/gems", "30"),
        ("player/42/email", "p42@example.test"),
    ] {
        for guess in [held, "a wrong guess"] {
            let refused = refusal(
                &mut session,
                "commit",
                json!({"set": {GEMS: "1"}, "why": "probe", "only_if": only_if(key, guess)}),
            );
            assert_eq!(refused, denied, "{key} guessed as {guess}");
        }
    }

    assert_eq!(dir.log_len(), before);
    assert_eq!(value_of(&mut session, GEMS), "95");
    drop(session);
    assert_eq!(dir.reopened().branches().collect::<Vec<_>>(), [MAIN_BRANCH]);
}

#[test]
fn a_put_with_only_if_on_a_key_the_token_cannot_read_is_refused_without_its_value() {
    let dir = TempDir::new("unreadable-put");
    let mut session = session(plain_store(&dir));
    let before = dir.log_len();
    let denied = format!("refused: {}", Denied::OutOfScope);

    for guess in ["30", "a wrong guess"] {
        let refused = refusal(
            &mut session,
            "put",
            json!({"set": {GEMS: "1"}, "only_if": only_if("player/7/gems", guess)}),
        );
        assert_eq!(refused, denied, "guessed as {guess}");
    }

    assert_eq!(dir.log_len(), before);
    assert_eq!(value_of(&mut session, GEMS), "95");
}

/// A token that may write and not read can still write, but cannot ask
/// what a key holds by way of a write.
#[test]
fn a_token_that_cannot_read_writes_without_only_if_and_not_with_it() {
    let dir = TempDir::new("write-only");
    let mut session = write_only_session(store(&dir));
    let before = dir.log_len();
    let denied = format!("refused: {}", Denied::OutOfScope);

    for guess in ["95", "a wrong guess"] {
        let refused = refusal(
            &mut session,
            "commit",
            json!({"set": {GEMS: "1"}, "why": "probe", "only_if": only_if(GEMS, guess)}),
        );
        assert_eq!(refused, denied, "guessed as {guess}");
    }
    assert_eq!(dir.log_len(), before);

    let (written, is_error) = call(
        &mut session,
        "commit",
        json!({"set": {GEMS: "1"}, "why": "no comparison"}),
    );
    assert!(!is_error, "{written}");
}

#[test]
fn a_malformed_only_if_writes_nothing() {
    let dir = TempDir::new("malformed");
    let mut session = session(store(&dir));
    let before = dir.log_len();

    for bad in [
        json!("95"),
        json!({"key": GEMS}),
        json!({"value": "95"}),
        json!({"key": GEMS, "value": 95}),
        json!({"key": GEMS, "value": "95", "branch": "main"}),
    ] {
        let refused = refusal(
            &mut session,
            "commit",
            json!({"set": {GEMS: "1"}, "why": "try", "only_if": bad}),
        );
        assert!(refused.starts_with("only_if "), "{bad}: {refused}");
    }

    assert_eq!(dir.log_len(), before);
    assert_eq!(value_of(&mut session, GEMS), "95");
}

fn sealed_store(dir: &TempDir) -> FileStore {
    let key_storage: Box<dyn KeyStorage + Send> =
        Box::new(FileKeyStorage::new(&dir.0.join("log.keys")));
    let keys = Keys::open(key_storage).expect("opens the key file");
    let storage = FileStorage::open(&dir.log()).expect("opens file");
    Store::open_sealed(storage, keys, SystemClock).expect("opens")
}

/// A value whose subject was erased reads as nothing, so it equals no
/// value; the refusal says it was erased, as `get` does.
#[test]
fn a_refusal_says_when_the_value_was_erased() {
    let dir = TempDir::new("erased");
    let mut store = sealed_store(&dir);
    store
        .commit(MAIN_BRANCH, vec![set(GEMS, "95")], by("game:shop", "sale"))
        .expect("commits");
    let mut first = session(store);
    let sealed = call(
        &mut first,
        "commit",
        json!({"set": {GEMS: "100"}, "why": "refund", "only_if": only_if(GEMS, "95")}),
    );
    assert!(!sealed.1, "a sealed value is compared as read: {sealed:?}");
    drop(first);
    let mut store = sealed_store(&dir);
    store
        .erase(b"player/42", by("ops:privacy", "account deletion request"))
        .expect("erases");
    let mut session = session(store);
    let before = dir.log_len();

    let refused = refusal(
        &mut session,
        "commit",
        json!({"set": {GEMS: "1"}, "why": "again", "only_if": only_if(GEMS, "100")}),
    );

    assert_eq!(
        refused,
        "nothing was written: \"player/42/gems\" holds nothing (its value was erased) on \
         agent/support, not the value only_if expected. Read it again and retry from what it \
         holds."
    );
    assert_eq!(dir.log_len(), before);
}
