//! Reads over the Redis protocol ask the token too: a connection that sent
//! `AUTH` is answered what its token may read and nothing that says what
//! lies outside it; one that did not reads everything as before, unless
//! the server requires authentication, which then refuses its reads as it
//! refuses its writes.
//!
//! The results are published in `docs/agents.md`. The data is synthetic.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, SystemTime};

use biscuit_auth::{Biscuit, BlockBuilder, KeyPair};
use serde_json::Value;
use umbrachyx::capability::{self, Grant, Narrowing, Operation};
use umbrachyx::log::{Edit, Engine, FileStorage};
use umbrachyx::server::{MAX_PAGE, Server};
use umbrachyx::store::{Committer, MAIN_BRANCH, Provenance, Store, SystemClock, short};

const BRANCH: &str = "agent/support";
const OTHER_BRANCH: &str = "agent/billing";
const DECIDED_BRANCH: &str = "agent/audit";
const AGENT: &str = "agent:support";
const PURPOSE: &str = "support tickets";
const DAY: Duration = Duration::from_secs(86_400);
const NOAUTH: &str = "NOAUTH Authentication required.";

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-read-auth-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn by(who: &str, why: &str) -> Provenance {
    Provenance {
        who: who.to_owned(),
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

/// Synthetic data. Main holds two players, a guild and a shop whose table
/// keeps only latest values. The branch served changes player 7's gems as
/// the agent, and player 8's and the guild's as somebody else. Another
/// branch has a change waiting, and a third had one rejected.
fn seeded(dir: &TempDir) -> Store<FileStorage, SystemClock> {
    let storage = FileStorage::open(&dir.0.join("log")).expect("opens file");
    let mut store = Store::open(storage, SystemClock).expect("opens store");
    store
        .declare_table(b"shop", Engine::Latest, by("ops:seed", "prices"))
        .expect("declares");
    store
        .commit(
            MAIN_BRANCH,
            vec![
                set("player/7/email", "seven@example.test"),
                set("player/7/gems", "7000"),
                set("player/8/gems", "8000"),
                set("guild/1/gems", "1000"),
                set("shop/1/gems", "5"),
            ],
            by("ops:seed", "seed"),
        )
        .expect("commits");
    for branch in [BRANCH, OTHER_BRANCH, DECIDED_BRANCH] {
        store.create_branch(branch, MAIN_BRANCH).expect("branches");
    }
    store
        .commit(
            BRANCH,
            vec![set("player/7/gems", "530")],
            by(AGENT, "ticket 8812"),
        )
        .expect("commits");
    store
        .commit(
            BRANCH,
            vec![set("player/8/gems", "880"), set("guild/1/gems", "1100")],
            by("agent:events", "season prize"),
        )
        .expect("commits");
    store
        .commit(
            OTHER_BRANCH,
            vec![set("guild/1/gems", "1200")],
            by("agent:billing", "invoice 31"),
        )
        .expect("commits");
    let decided = store
        .commit(
            DECIDED_BRANCH,
            vec![set("guild/1/gems", "1300")],
            by("agent:audit", "recount"),
        )
        .expect("commits");
    store
        .reject(DECIDED_BRANCH, &decided, by("person:lead", "not this way"))
        .expect("rejects");
    store
}

/// A RESP reply, read whole.
#[derive(Debug, PartialEq)]
enum Resp {
    Simple(String),
    Error(String),
    Integer(i64),
    Bulk(Option<String>),
    Array(Vec<Resp>),
}

fn read(reader: &mut BufReader<TcpStream>) -> Resp {
    let mut line = String::new();
    reader.read_line(&mut line).expect("reads a line");
    let line = line.trim_end_matches("\r\n");
    let (kind, rest) = line.split_at(1);
    match kind {
        "+" => Resp::Simple(rest.to_owned()),
        "-" => Resp::Error(rest.to_owned()),
        ":" => Resp::Integer(rest.parse().expect("an integer")),
        "$" => {
            let len: i64 = rest.parse().expect("a length");
            if len < 0 {
                return Resp::Bulk(None);
            }
            let mut bytes = vec![0; len as usize + 2];
            reader.read_exact(&mut bytes).expect("reads the value");
            bytes.truncate(len as usize);
            Resp::Bulk(Some(String::from_utf8(bytes).expect("text")))
        }
        "*" => {
            let len: usize = rest.parse().expect("a length");
            Resp::Array((0..len).map(|_| read(reader)).collect())
        }
        other => panic!("unknown reply kind {other:?}"),
    }
}

struct Client {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
}

impl Client {
    fn ask(&mut self, args: &[&str]) -> Resp {
        let mut bytes = format!("*{}\r\n", args.len()).into_bytes();
        for arg in args {
            bytes.extend_from_slice(format!("${}\r\n{arg}\r\n", arg.len()).as_bytes());
        }
        self.writer.write_all(&bytes).expect("sends");
        read(&mut self.reader)
    }

    fn auth(&mut self, token: &str) {
        assert_eq!(self.ask(&["AUTH", token]), Resp::Simple("OK".to_owned()));
    }

    /// The text of a bulk reply.
    fn text(&mut self, args: &[&str]) -> String {
        match self.ask(args) {
            Resp::Bulk(Some(text)) => text,
            other => panic!("{args:?} answered {other:?}"),
        }
    }

    /// The JSON a history command answers.
    fn json(&mut self, args: &[&str]) -> Value {
        serde_json::from_str(&self.text(args)).expect("JSON")
    }

    /// The first word of an error reply.
    fn refusal(&mut self, args: &[&str]) -> String {
        match self.ask(args) {
            Resp::Error(text) => text,
            other => panic!("{args:?} was not refused: {other:?}"),
        }
    }

    /// One `SCAN` call: the next cursor and the keys.
    fn scan(&mut self, cursor: &str, count: &str) -> (String, Vec<String>) {
        let Resp::Array(reply) = self.ask(&["SCAN", cursor, "COUNT", count]) else {
            panic!("SCAN answers an array");
        };
        let [Resp::Bulk(Some(next)), Resp::Array(keys)] = reply.as_slice() else {
            panic!("SCAN answers a cursor and keys: {reply:?}");
        };
        let keys = keys
            .iter()
            .map(|key| match key {
                Resp::Bulk(Some(key)) => key.clone(),
                other => panic!("a key, got {other:?}"),
            })
            .collect();
        (next.clone(), keys)
    }
}

struct Served {
    _committer: Committer<FileStorage, SystemClock>,
    client: Client,
    main_head: String,
}

fn start(dir: &TempDir, configure: impl FnOnce(Server) -> Server) -> Served {
    serve(seeded(dir), configure)
}

fn serve(
    store: Store<FileStorage, SystemClock>,
    configure: impl FnOnce(Server) -> Server,
) -> Served {
    let main_head = store
        .head(MAIN_BRANCH)
        .map(|id| short(&id))
        .expect("a head");
    let committer = Committer::start(store);
    let server = configure(
        Server::new(BRANCH, committer.writer(), committer.reader()).expect("serves a branch"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = listener.local_addr().expect("has an address");
    thread::spawn(move || server.serve(listener));
    let stream = TcpStream::connect(address).expect("connects");
    let reader = BufReader::new(stream.try_clone().expect("clones"));
    Served {
        _committer: committer,
        client: Client {
            writer: stream,
            reader,
        },
        main_head,
    }
}

fn issue(root: &KeyPair, operations: &[Operation], prefix: &str, expires: SystemTime) -> Vec<u8> {
    capability::issue(
        root,
        &Grant {
            operations,
            key_prefix: prefix,
            columns: &["gems"],
            purpose: PURPOSE,
            expires,
            subject: AGENT,
            branch: BRANCH,
        },
    )
    .expect("issues")
}

fn text(token: &[u8]) -> String {
    capability::to_text(token).expect("prints")
}

/// A token for the gems of the keys under `prefix`.
fn reads(root: &KeyPair, prefix: &str) -> String {
    text(&issue(
        root,
        &[Operation::Read, Operation::Write],
        prefix,
        SystemTime::now() + DAY,
    ))
}

/// A token for player 7's gems, as an agent is given.
fn agent(root: &KeyPair) -> String {
    reads(root, "player/7/")
}

/// The agent's token after its holder appended `check`, as any holder of
/// a biscuit can before handing it on.
fn kept_to(root: &KeyPair, check: &str) -> String {
    let token = issue(
        root,
        &[Operation::Read, Operation::Write],
        "player/7/",
        SystemTime::now() + DAY,
    );
    let block = BlockBuilder::new()
        .code_with_params(check, HashMap::new(), HashMap::new())
        .expect("parses");
    let narrowed = Biscuit::from(&token, root.public())
        .and_then(|token| token.append(block))
        .and_then(|token| token.to_vec())
        .expect("appends");
    text(&narrowed)
}

fn strings(value: &Value, field: &str) -> Vec<String> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item[field].as_str().expect("text").to_owned())
        .collect()
}

/// A field of one element of `UMBRA.PENDING` or `UMBRA.DECISIONS`.
fn fields(reply: &Resp, name: &str) -> Vec<String> {
    let Resp::Array(elements) = reply else {
        panic!("an array, got {reply:?}");
    };
    elements
        .iter()
        .map(|element| {
            let Resp::Array(items) = element else {
                panic!("an element is an array, got {element:?}");
            };
            let at = items
                .iter()
                .position(|item| *item == Resp::Bulk(Some(name.to_owned())))
                .expect("has the field");
            match &items[at + 1] {
                Resp::Bulk(Some(text)) => text.clone(),
                other => panic!("text, got {other:?}"),
            }
        })
        .collect()
}

#[test]
fn a_token_reads_a_key_inside_it() {
    let dir = TempDir::new("inside");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
    assert_eq!(
        client.ask(&["TYPE", "player/7/gems"]),
        Resp::Simple("string".to_owned())
    );
    assert_eq!(client.ask(&["TTL", "player/7/gems"]), Resp::Integer(-1));
    assert_eq!(client.ask(&["GET", "player/7/nothing"]), {
        // Outside the token's columns, so refused, not nil.
        Resp::Error("NOPERM the request is outside what the token allows".to_owned())
    });
}

#[test]
fn a_token_cannot_get_a_key_outside_it_and_is_not_told_whether_it_exists() {
    let dir = TempDir::new("outside");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    for command in ["GET", "TYPE", "TTL"] {
        let refusals: Vec<String> = [
            "player/8/gems",
            "player/7/email",
            "guild/1/gems",
            "shop/1/gems",
            "player/70/gems",
            "player/9/gems",
            "nobody/wrote/this",
        ]
        .iter()
        .map(|key| client.refusal(&[command, key]))
        .collect();

        assert!(
            refusals[0].starts_with("NOPERM "),
            "{command}: {refusals:?}"
        );
        // A key that holds a value is refused in the words of one that
        // holds none.
        assert!(
            refusals.iter().all(|refusal| *refusal == refusals[0]),
            "{command}: {refusals:?}"
        );
    }
}

#[test]
fn scan_lists_only_the_keys_the_token_may_read() {
    let dir = TempDir::new("scan");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let (next, keys) = client.scan("0", "100");

    assert_eq!(keys, ["player/7/gems"]);
    assert_eq!(next, "0");
    let Resp::Array(matched) = client.ask(&["SCAN", "0", "MATCH", "*", "COUNT", "100"]) else {
        panic!("SCAN answers an array");
    };
    assert_eq!(
        matched[1],
        Resp::Array(vec![Resp::Bulk(Some("player/7/gems".to_owned()))])
    );
}

/// Between the two keys this token reads lie keys it does not. A cursor
/// that counted them, or a page left short by them, would say so.
#[test]
fn a_scan_cursor_counts_only_the_keys_the_token_is_for() {
    let dir = TempDir::new("cursor");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&reads(&root, "player/"));

    let first = client.scan("0", "1");
    let second = client.scan(&first.0, "1");

    assert_eq!(first, ("1".to_owned(), vec!["player/7/gems".to_owned()]));
    assert_eq!(second, ("0".to_owned(), vec!["player/8/gems".to_owned()]));
}

#[test]
fn a_token_narrowed_by_its_holder_reads_and_lists_only_what_is_left() {
    let dir = TempDir::new("narrowed");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    let wide = issue(
        &root,
        &[Operation::Read, Operation::Write],
        "player/",
        SystemTime::now() + DAY,
    );
    let narrowed = capability::narrow(
        &wide,
        root.public(),
        &Narrowing {
            key_prefix: Some("player/8/"),
            ..Narrowing::default()
        },
    )
    .expect("narrows");
    client.auth(&text(&narrowed));

    assert_eq!(client.text(&["GET", "player/8/gems"]), "880");
    assert!(
        client
            .refusal(&["GET", "player/7/gems"])
            .starts_with("NOPERM ")
    );
    // Player 7's gems come before player 8's and are not counted.
    assert_eq!(
        client.scan("0", "1"),
        ("0".to_owned(), vec!["player/8/gems".to_owned()])
    );
}

#[test]
fn the_history_of_a_key_outside_the_token_is_refused() {
    let dir = TempDir::new("history");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let own = client.json(&["UMBRA.HISTORY", BRANCH, "player/7/gems"]);
    let others = client.refusal(&["UMBRA.HISTORY", BRANCH, "player/8/gems"]);
    let nobodys = client.refusal(&["UMBRA.HISTORY", BRANCH, "player/9/gems"]);
    let latest = client.refusal(&["UMBRA.HISTORY", BRANCH, "shop/1/gems"]);

    assert_eq!(strings(&own["changes"], "value"), ["530", "7000"]);
    assert!(others.starts_with("NOPERM "), "{others}");
    assert_eq!(nobodys, others);
    // Not `NOHISTORY`, which would say the table is declared.
    assert_eq!(latest, others);
}

#[test]
fn cells_list_only_what_the_token_may_read() {
    let dir = TempDir::new("cells");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let all = client.json(&["UMBRA.CELLS", BRANCH]);
    let from_outside = client.json(&["UMBRA.CELLS", BRANCH, "guild/1/gems"]);
    let after_own = client.json(&["UMBRA.CELLS", BRANCH, "player/7/gems"]);
    let on_main = client.json(&["UMBRA.CELLS", MAIN_BRANCH]);

    assert_eq!(strings(&all["cells"], "key"), ["player/7/gems"]);
    assert_eq!(all["next"], Value::Null);
    // The shop's table keeps no history, and the token does not reach it.
    assert_eq!(all["omitted_tables"], serde_json::json!([]));
    assert_eq!(strings(&from_outside["cells"], "key"), ["player/7/gems"]);
    assert_eq!(after_own["cells"], serde_json::json!([]));
    assert_eq!(strings(&on_main["cells"], "value"), ["7000"]);
}

#[test]
fn a_diff_leaves_out_the_keys_the_token_cannot_read() {
    let dir = TempDir::new("diff");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let main_head = served.main_head.clone();
    let client = &mut served.client;
    client.auth(&agent(&root));

    for (from, to) in [
        (MAIN_BRANCH, BRANCH),
        (main_head.as_str(), BRANCH),
        ("main~0", "agent/support~0"),
    ] {
        let diff = client.json(&["UMBRA.DIFF", from, to]);

        assert_eq!(
            strings(&diff["changes"], "key"),
            ["player/7/gems"],
            "{from}..{to}"
        );
        assert_eq!(diff["changes"][0]["after"], "530");
        assert_eq!(diff["more"], false);
        assert_eq!(diff["omitted_tables"], serde_json::json!([]));
    }
    // From before any commit, every key the branch holds is a change.
    let from_nothing = client.json(&["UMBRA.DIFF", "-", BRANCH]);
    assert_eq!(strings(&from_nothing["changes"], "key"), ["player/7/gems"]);
}

/// Every value a diff shows comes from one of its two sides, so the token
/// is asked about each key on both. A token its holder kept off `main`
/// is shown nothing of a key that differs there, however the side is
/// named: half a row would still say that the other side differs. The
/// token says that branch is not its own, so the diff is refused whole,
/// as the MCP session refuses it.
#[test]
fn a_diff_shows_nothing_of_a_key_the_token_may_read_on_one_side_only() {
    let dir = TempDir::new("diff-sides");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let main_head = served.main_head.clone();
    let client = &mut served.client;
    for check in [
        r#"check if branch("agent/support");"#,
        r#"check if branch($b), $b != "main";"#,
    ] {
        client.auth(&kept_to(&root, check));

        // What the token reads where it may, and is refused where it may not.
        assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
        let own = client.json(&["UMBRA.DIFF", "agent/support~2", BRANCH]);
        assert_eq!(strings(&own["changes"], "key"), ["player/7/gems"]);

        let reads: [&[&str]; 8] = [
            &["UMBRA.DIFF", MAIN_BRANCH, BRANCH],
            &["UMBRA.DIFF", BRANCH, MAIN_BRANCH],
            &["UMBRA.DIFF", "main~0", BRANCH],
            &["UMBRA.DIFF", main_head.as_str(), BRANCH],
            &["UMBRA.DIFF", BRANCH, main_head.as_str()],
            &["UMBRA.HISTORY", MAIN_BRANCH, "player/7/gems"],
            &["UMBRA.CELLS", MAIN_BRANCH],
            &["UMBRA.LOG", MAIN_BRANCH],
        ];
        for read in reads {
            let refusal = client.refusal(read);

            assert!(
                refusal.starts_with("NOPERM "),
                "{check}, {read:?}: {refusal}"
            );
            assert!(!refusal.contains("7000"), "{check}, {read:?}: {refusal}");
            assert!(!refusal.contains("530"), "{check}, {read:?}: {refusal}");
        }
    }
}

#[test]
fn the_log_lists_only_commits_that_changed_a_key_the_token_may_read() {
    let dir = TempDir::new("log");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let log = client.json(&["UMBRA.LOG", BRANCH]);

    // Not the commit that changed player 8's gems and the guild's.
    assert_eq!(strings(&log["commits"], "who"), [AGENT, "ops:seed"]);
    assert_eq!(log["more"], false);
}

#[test]
fn tables_name_only_the_tables_the_token_reaches() {
    let dir = TempDir::new("tables");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    let open = client.json(&["UMBRA.TABLES"]);
    client.auth(&agent(&root));
    let agents = client.json(&["UMBRA.TABLES"]);
    client.auth(&reads(&root, "shop/"));
    let shops = client.json(&["UMBRA.TABLES"]);

    assert_eq!(strings(&open["tables"], "name"), ["shop"]);
    assert_eq!(agents["tables"], serde_json::json!([]));
    assert_eq!(strings(&shops["tables"], "name"), ["shop"]);
    // A table the token reaches is named where it is left out.
    let cells = client.json(&["UMBRA.CELLS", BRANCH]);
    assert_eq!(cells["omitted_tables"], serde_json::json!(["shop"]));
}

#[test]
fn pending_and_decisions_show_an_agent_only_its_own_branch() {
    let dir = TempDir::new("pending");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    let mut open = fields(&client.ask(&["UMBRA.PENDING"]), "branch");
    open.sort();
    let open_decisions = fields(&client.ask(&["UMBRA.DECISIONS"]), "branch");
    client.auth(&agent(&root));
    let agents = fields(&client.ask(&["UMBRA.PENDING"]), "branch");
    let agents_decisions = fields(&client.ask(&["UMBRA.DECISIONS"]), "branch");
    // A person who approves needs the whole list to decide from.
    client.auth(&text(&issue(
        &root,
        &[Operation::Read, Operation::Approve],
        "player/",
        SystemTime::now() + DAY,
    )));
    let mut approvers = fields(&client.ask(&["UMBRA.PENDING"]), "branch");
    approvers.sort();
    let approvers_decisions = fields(&client.ask(&["UMBRA.DECISIONS"]), "branch");

    assert_eq!(open, [OTHER_BRANCH, BRANCH]);
    assert_eq!(open_decisions, [DECIDED_BRANCH]);
    assert_eq!(agents, [BRANCH]);
    assert!(agents_decisions.is_empty(), "{agents_decisions:?}");
    assert_eq!(approvers, open);
    assert_eq!(approvers_decisions, open_decisions);
}

#[test]
fn a_connection_without_auth_reads_everything_as_before() {
    let dir = TempDir::new("open");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;

    assert_eq!(client.text(&["GET", "player/8/gems"]), "880");
    assert_eq!(
        client.text(&["GET", "player/7/email"]),
        "seven@example.test"
    );
    assert_eq!(client.ask(&["GET", "nobody/wrote/this"]), Resp::Bulk(None));
    assert_eq!(
        client.ask(&["TYPE", "guild/1/gems"]),
        Resp::Simple("string".to_owned())
    );
    assert_eq!(client.ask(&["TTL", "nobody/wrote/this"]), Resp::Integer(-2));
    let (next, mut keys) = client.scan("0", "100");
    keys.sort();
    assert_eq!(next, "0");
    assert_eq!(
        keys,
        [
            "guild/1/gems",
            "player/7/email",
            "player/7/gems",
            "player/8/gems",
            "shop/1/gems"
        ]
    );
    let diff = client.json(&["UMBRA.DIFF", MAIN_BRANCH, BRANCH]);
    assert_eq!(
        strings(&diff["changes"], "key"),
        ["guild/1/gems", "player/7/gems", "player/8/gems"]
    );
    let cells = client.json(&["UMBRA.CELLS", BRANCH]);
    assert_eq!(cells["cells"].as_array().map(Vec::len), Some(4));
    assert_eq!(cells["omitted_tables"], serde_json::json!(["shop"]));
    let log = client.json(&["UMBRA.LOG", BRANCH]);
    assert_eq!(
        strings(&log["commits"], "who"),
        ["agent:events", AGENT, "ops:seed"]
    );
    let history = client.json(&["UMBRA.HISTORY", BRANCH, "player/8/gems"]);
    assert_eq!(strings(&history["changes"], "value"), ["880", "8000"]);
    let branches = client.json(&["UMBRA.BRANCHES"]);
    assert_eq!(branches["branches"].as_array().map(Vec::len), Some(4));
}

#[test]
fn with_require_auth_a_read_without_auth_is_refused() {
    let dir = TempDir::new("required");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| {
        server.public_key(root.public()).require_auth(true)
    });
    let client = &mut served.client;
    let reads: [&[&str]; 14] = [
        &["GET", "player/7/gems"],
        &["GET", "nobody/wrote/this"],
        &["TYPE", "player/7/gems"],
        &["TTL", "player/7/gems"],
        &["SCAN", "0"],
        &["UMBRA.BRANCHES"],
        &["UMBRA.TABLES"],
        &["UMBRA.CELLS", BRANCH],
        &["UMBRA.HISTORY", BRANCH, "player/7/gems"],
        &["UMBRA.LOG", BRANCH],
        &["UMBRA.DIFF", MAIN_BRANCH, BRANCH],
        &["UMBRA.PENDING"],
        &["UMBRA.DECISIONS"],
        // Told to authenticate before being told how the command is written.
        &["UMBRA.DIFF", MAIN_BRANCH],
    ];

    for read in reads {
        assert_eq!(client.refusal(read), NOAUTH, "{read:?}");
    }
    // What a client needs to connect and authenticate stays open.
    assert_eq!(client.ask(&["PING"]), Resp::Simple("PONG".to_owned()));
    client.auth(&agent(&root));
    assert_eq!(client.text(&["GET", "player/7/gems"]), "530");
    assert_eq!(client.scan("0", "100").1, ["player/7/gems"]);
}

#[test]
fn an_expired_token_reads_and_lists_nothing() {
    let dir = TempDir::new("expired");
    let root = KeyPair::new();
    let mut served = start(&dir, |server| server.public_key(root.public()));
    let client = &mut served.client;
    let expired = issue(
        &root,
        &[Operation::Read, Operation::Write],
        "player/7/",
        SystemTime::now() - DAY,
    );
    client.auth(&text(&expired));
    let reads: [&[&str]; 10] = [
        &["GET", "player/7/gems"],
        &["TYPE", "player/7/gems"],
        &["SCAN", "0"],
        &["UMBRA.TABLES"],
        &["UMBRA.CELLS", BRANCH],
        &["UMBRA.HISTORY", BRANCH, "player/7/gems"],
        &["UMBRA.LOG", BRANCH],
        &["UMBRA.DIFF", MAIN_BRANCH, BRANCH],
        &["UMBRA.PENDING"],
        &["UMBRA.DECISIONS"],
    ];

    for read in reads {
        assert_eq!(
            client.refusal(read),
            "NOPERM the token has expired",
            "{read:?}"
        );
    }
}

/// More cells and changes than one answer holds, with a key the token
/// cannot read after each it can. `next` is a key the token may read, and
/// `more` is of those keys only.
#[test]
fn a_page_ends_on_a_key_the_token_may_read() {
    const SLOTS: usize = MAX_PAGE + 5;
    let dir = TempDir::new("pages");
    let root = KeyPair::new();
    let mut store = seeded(&dir);
    let edits = (0..SLOTS)
        .flat_map(|slot| {
            [
                set(&format!("player/7/slot/{slot:04}/gems"), "1"),
                set(&format!("player/7/slot/{slot:04}/owner"), "seven"),
            ]
        })
        .collect();
    store
        .commit(BRANCH, edits, by(AGENT, "ticket 8813"))
        .expect("commits");
    let mut served = serve(store, |server| server.public_key(root.public()));
    let client = &mut served.client;
    client.auth(&agent(&root));

    let first = client.json(&["UMBRA.CELLS", BRANCH]);
    let next = first["next"].as_str().expect("more follow").to_owned();
    let second = client.json(&["UMBRA.CELLS", BRANCH, &next]);
    let diff = client.json(&["UMBRA.DIFF", MAIN_BRANCH, BRANCH]);

    // Player 7's own gems, then the slots in order.
    assert_eq!(first["cells"].as_array().map(Vec::len), Some(MAX_PAGE));
    assert_eq!(next, format!("player/7/slot/{:04}/gems", MAX_PAGE - 2));
    assert_eq!(second["cells"].as_array().map(Vec::len), Some(6));
    assert_eq!(second["next"], Value::Null);
    assert_eq!(diff["changes"].as_array().map(Vec::len), Some(MAX_PAGE));
    assert_eq!(diff["more"], true);
    for answer in [&first, &second, &diff] {
        assert!(!answer.to_string().contains("owner"), "{answer}");
    }
}
