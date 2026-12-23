//! What the tests of reads over the Redis protocol share: synthetic data,
//! a server over it, a client that reads whole replies, and tokens.

// Each test binary uses its own part of this.
#![allow(dead_code, unused_imports)]

pub use std::collections::HashMap;
pub use std::io::{BufRead, BufReader, Read, Write};
pub use std::net::{TcpListener, TcpStream};
pub use std::path::PathBuf;
pub use std::thread;
pub use std::time::{Duration, SystemTime};

pub use biscuit_auth::{Biscuit, BlockBuilder, KeyPair};
pub use serde_json::Value;
pub use umbrachyx::capability::{self, Grant, Narrowing, Operation};
pub use umbrachyx::log::{Edit, Engine, FileStorage};
pub use umbrachyx::server::{MAX_PAGE, Server};
pub use umbrachyx::store::{Committer, MAIN_BRANCH, Provenance, Store, SystemClock, short};

pub const BRANCH: &str = "agent/support";
pub const OTHER_BRANCH: &str = "agent/billing";
pub const DECIDED_BRANCH: &str = "agent/audit";
pub const AGENT: &str = "agent:support";
pub const PURPOSE: &str = "support tickets";
pub const DAY: Duration = Duration::from_secs(86_400);
pub const NOAUTH: &str = "NOAUTH Authentication required.";

/// A fresh directory per test, removed when the test ends.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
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

pub fn by(who: &str, why: &str) -> Provenance {
    Provenance {
        who: who.to_owned(),
        why: why.to_owned(),
        approved_by: None,
    }
}

pub fn set(key: &str, value: &str) -> Edit {
    Edit {
        key: key.as_bytes().to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }
}

/// Synthetic data. Main holds two players, a guild and a shop whose table
/// keeps only latest values. The branch served changes player 7's gems as
/// the agent, and player 8's and the guild's as somebody else. Another
/// branch has a change waiting, and a third had one rejected.
pub fn seeded(dir: &TempDir) -> Store<FileStorage, SystemClock> {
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
pub enum Resp {
    Simple(String),
    Error(String),
    Integer(i64),
    Bulk(Option<String>),
    Array(Vec<Resp>),
}

pub fn read(reader: &mut BufReader<TcpStream>) -> Resp {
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

pub struct Client {
    writer: TcpStream,
    reader: BufReader<TcpStream>,
}

impl Client {
    pub fn new(writer: TcpStream, reader: BufReader<TcpStream>) -> Self {
        Self { writer, reader }
    }

    pub fn ask(&mut self, args: &[&str]) -> Resp {
        let mut bytes = format!("*{}\r\n", args.len()).into_bytes();
        for arg in args {
            bytes.extend_from_slice(format!("${}\r\n{arg}\r\n", arg.len()).as_bytes());
        }
        self.writer.write_all(&bytes).expect("sends");
        read(&mut self.reader)
    }

    pub fn auth(&mut self, token: &str) {
        assert_eq!(self.ask(&["AUTH", token]), Resp::Simple("OK".to_owned()));
    }

    /// The text of a bulk reply.
    pub fn text(&mut self, args: &[&str]) -> String {
        match self.ask(args) {
            Resp::Bulk(Some(text)) => text,
            other => panic!("{args:?} answered {other:?}"),
        }
    }

    /// The JSON a history command answers.
    pub fn json(&mut self, args: &[&str]) -> Value {
        serde_json::from_str(&self.text(args)).expect("JSON")
    }

    /// The first word of an error reply.
    pub fn refusal(&mut self, args: &[&str]) -> String {
        match self.ask(args) {
            Resp::Error(text) => text,
            other => panic!("{args:?} was not refused: {other:?}"),
        }
    }

    /// One `SCAN` call: the next cursor and the keys.
    pub fn scan(&mut self, cursor: &str, count: &str) -> (String, Vec<String>) {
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

pub struct Served {
    _committer: Committer<FileStorage, SystemClock>,
    pub client: Client,
    pub main_head: String,
}

pub fn start(dir: &TempDir, configure: impl FnOnce(Server) -> Server) -> Served {
    serve(seeded(dir), configure)
}

pub fn serve(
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

pub fn issue(
    root: &KeyPair,
    operations: &[Operation],
    prefix: &str,
    expires: SystemTime,
) -> Vec<u8> {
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

pub fn text(token: &[u8]) -> String {
    capability::to_text(token).expect("prints")
}

/// A token for the gems of the keys under `prefix`.
pub fn reads(root: &KeyPair, prefix: &str) -> String {
    text(&issue(
        root,
        &[Operation::Read, Operation::Write],
        prefix,
        SystemTime::now() + DAY,
    ))
}

/// A token for player 7's gems, as an agent is given.
pub fn agent(root: &KeyPair) -> String {
    reads(root, "player/7/")
}

/// The agent's token after its holder appended `check`, as any holder of
/// a biscuit can before handing it on.
pub fn kept_to(root: &KeyPair, check: &str) -> String {
    kept(root, "player/7/", check)
}

/// A token for the gems of the keys under `prefix`, after its holder
/// appended `check`.
pub fn kept(root: &KeyPair, prefix: &str, check: &str) -> String {
    let token = issue(
        root,
        &[Operation::Read, Operation::Write],
        prefix,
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

/// A token for a person who approves changes to the players' gems.
pub fn approver(root: &KeyPair) -> String {
    text(&issue(
        root,
        &[Operation::Read, Operation::Approve],
        "player/",
        SystemTime::now() + DAY,
    ))
}

/// One field of one element of `UMBRA.PENDING`, whatever it holds.
pub fn field<'a>(element: &'a Resp, name: &str) -> &'a Resp {
    let Resp::Array(items) = element else {
        panic!("an element is an array, got {element:?}");
    };
    let at = items
        .iter()
        .position(|item| *item == Resp::Bulk(Some(name.to_owned())))
        .expect("has the field");
    &items[at + 1]
}

pub fn strings(value: &Value, field: &str) -> Vec<String> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item[field].as_str().expect("text").to_owned())
        .collect()
}

/// A field of one element of `UMBRA.PENDING` or `UMBRA.DECISIONS`.
pub fn fields(reply: &Resp, name: &str) -> Vec<String> {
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
