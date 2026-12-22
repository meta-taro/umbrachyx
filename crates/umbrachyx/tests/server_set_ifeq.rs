//! `SET key value IFEQ comparison-value` over the server, as Valkey 8.1
//! takes it: the key is set only if it holds the comparison value when
//! the write is applied, and the reply is `OK`, or nil if it was not
//! set. With `GET` the reply is what the key held before instead, or
//! nil if it held nothing: the key was set if that is the comparison
//! value.
//!
//! The data is synthetic: tasks that agents claim, leases and a cache.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use umbrachyx::log::{Engine, FileStorage};
use umbrachyx::server::Server;
use umbrachyx::store::{Committer, MAIN_BRANCH, Provenance, Store, SystemClock};

const BRANCH: &str = "agents";
const CLIENTS: usize = 8;
const ROUNDS: usize = 20;
/// One key of each kind of table: with history, plain and plain-async.
const KEYS: [&str; 3] = ["task/7/owner", "lease/7/holder", "cache/7/summary"];

type FileStore = Store<FileStorage, SystemClock>;

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "umbrachyx-server-set-ifeq-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn open(&self) -> FileStore {
        let storage = FileStorage::open(&self.0.join("log")).expect("opens file");
        Store::open(storage, SystemClock).expect("opens store")
    }

    /// A store with `lease` declared plain, `cache` plain-async, and
    /// `BRANCH` made from main; `task` keeps its history.
    fn store(&self) -> FileStore {
        let mut store = self.open();
        for (table, engine) in [("lease", Engine::Plain), ("cache", Engine::PlainAsync)] {
            let provenance = Provenance {
                who: "test".to_owned(),
                why: "it needs no past".to_owned(),
                approved_by: None,
            };
            store
                .declare_table(table.as_bytes(), engine, provenance)
                .expect("declares");
        }
        store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
        store
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Serves `BRANCH` of `store` on a free port of this machine, with two
/// serving threads.
fn serve(store: FileStore) -> (Committer<FileStorage, SystemClock>, SocketAddr) {
    let committer = Committer::start(store);
    let server = Server::new(BRANCH, committer.writer(), committer.reader())
        .expect("serves a branch")
        .threads(2)
        .sync_every(Duration::from_millis(20));
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = listener.local_addr().expect("has an address");
    thread::spawn(move || server.serve(listener));
    (committer, address)
}

fn connect(address: SocketAddr) -> TcpStream {
    TcpStream::connect(address).expect("connects")
}

fn command(args: &[&str]) -> Vec<u8> {
    let mut bytes = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        bytes.extend_from_slice(format!("${}\r\n{arg}\r\n", arg.len()).as_bytes());
    }
    bytes
}

/// One line of a reply, without its `\r\n`.
fn read_line(client: &mut TcpStream) -> String {
    let mut line = Vec::new();
    let mut byte = [0];
    while !line.ends_with(b"\r\n") {
        client.read_exact(&mut byte).expect("reads a line");
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).expect("a line is text")
}

/// One reply as a client shows it: a status or an error as sent, `nil`,
/// or a bulk string's text.
fn read_reply(client: &mut TcpStream) -> String {
    let line = read_line(client);
    if line == "$-1" {
        return "nil".to_owned();
    }
    let Some(len) = line.strip_prefix('$') else {
        return line;
    };
    let len: usize = len.parse().expect("a bulk string says its length");
    let mut body = vec![0; len + 2];
    client.read_exact(&mut body).expect("reads the body");
    String::from_utf8(body[..len].to_vec()).expect("the value is text")
}

fn ask(client: &mut TcpStream, args: &[&str]) -> String {
    client.write_all(&command(args)).expect("sends");
    read_reply(client)
}

#[test]
fn a_key_is_set_only_if_it_holds_the_comparison_value() {
    let dir = TempDir::new("ifeq");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        assert_eq!(ask(&mut client, &["SET", key, "free"]), "+OK");

        let set = ask(&mut client, &["SET", key, "agent-a", "IFEQ", "free"]);
        let not_set = ask(&mut client, &["set", key, "agent-b", "ifeq", "free"]);

        assert_eq!(set, "+OK", "{key}");
        assert_eq!(not_set, "nil", "{key}");
        assert_eq!(ask(&mut client, &["GET", key]), "agent-a", "{key}");
    }
}

#[test]
fn a_key_that_holds_nothing_is_not_set() {
    let dir = TempDir::new("missing");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        let not_set = ask(&mut client, &["SET", key, "agent-a", "IFEQ", ""]);
        let with_get = ask(&mut client, &["SET", key, "agent-a", "IFEQ", "", "GET"]);

        assert_eq!(not_set, "nil", "{key}");
        assert_eq!(with_get, "nil", "{key}");
        assert_eq!(ask(&mut client, &["GET", key]), "nil", "{key}");
    }
}

#[test]
fn with_get_the_reply_is_what_the_key_held_whether_or_not_it_was_set() {
    let dir = TempDir::new("get");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        assert_eq!(ask(&mut client, &["SET", key, "free"]), "+OK");

        let set = ask(&mut client, &["SET", key, "agent-a", "IFEQ", "free", "GET"]);
        let not_set = ask(&mut client, &["SET", key, "agent-b", "GET", "IFEQ", "free"]);

        assert_eq!(set, "free", "{key}: set, so the comparison value");
        assert_eq!(not_set, "agent-a", "{key}: not set, so what to retry from");
        assert_eq!(ask(&mut client, &["GET", key]), "agent-a", "{key}");
    }
}

/// Sent without waiting for replies, each `SET` is compared with what
/// the ones before it on the connection wrote, whichever thread applied
/// them.
#[test]
fn pipelined_sets_are_compared_in_the_order_sent() {
    const TIMES: usize = 50;
    let dir = TempDir::new("pipelined");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        let mut requests = Vec::new();
        for n in 0..TIMES {
            let (old, new) = (format!("v{n}"), format!("v{}", n + 1));
            requests.extend(command(&["SET", key, &old]));
            requests.extend(command(&["SET", key, &new, "IFEQ", &old]));
            requests.extend(command(&["SET", key, "late", "IFEQ", &old]));
            requests.extend(command(&["GET", key]));
        }
        client.write_all(&requests).expect("sends");

        for n in 0..TIMES {
            let replies: Vec<String> = (0..4).map(|_| read_reply(&mut client)).collect();
            let new = format!("v{}", n + 1);
            assert_eq!(replies, ["+OK", "+OK", "nil", new.as_str()], "{key} {n}");
        }
    }
}

/// Every client read the same value and asks for it. Whichever `SET`
/// is applied first changes it, so every other client is told nil, on
/// any kind of table.
#[test]
fn of_clients_racing_to_set_one_key_exactly_one_is_answered_ok() {
    let dir = TempDir::new("race");
    let (_committer, address) = serve(dir.store());
    let mut seed = connect(address);

    for key in KEYS {
        for round in 0..ROUNDS {
            let before = format!("round-{round}");
            assert_eq!(ask(&mut seed, &["SET", key, &before]), "+OK");
            let barrier = Arc::new(Barrier::new(CLIENTS));
            let clients: Vec<_> = (0..CLIENTS)
                .map(|n| {
                    let (barrier, before) = (Arc::clone(&barrier), before.clone());
                    thread::spawn(move || {
                        let mut client = connect(address);
                        let mine = format!("agent-{n}");
                        barrier.wait();
                        (
                            ask(&mut client, &["SET", key, &mine, "IFEQ", &before]),
                            mine,
                        )
                    })
                })
                .collect();

            let answers: Vec<(String, String)> = clients
                .into_iter()
                .map(|client| client.join().expect("the client did not panic"))
                .collect();

            let winners: Vec<&String> = answers
                .iter()
                .filter(|(reply, _)| reply == "+OK")
                .map(|(_, mine)| mine)
                .collect();
            assert_eq!(winners.len(), 1, "{key} round {round}: {answers:?}");
            let others = answers.iter().filter(|(reply, _)| reply == "nil").count();
            assert_eq!(others, CLIENTS - 1, "{key} round {round}: {answers:?}");
            assert_eq!(&ask(&mut seed, &["GET", key]), winners[0]);
        }
    }
}

#[test]
fn a_set_made_with_ifeq_is_there_after_a_restart() {
    let dir = TempDir::new("restart");
    let (committer, address) = serve(dir.store());
    let mut client = connect(address);
    for key in KEYS {
        assert_eq!(ask(&mut client, &["SET", key, "free"]), "+OK");
        let set = ask(&mut client, &["SET", key, "agent-a", "IFEQ", "free"]);
        assert_eq!(set, "+OK");
    }

    drop(committer.stop());
    let store = dir.open();

    for key in KEYS {
        let held = store.get(BRANCH, key.as_bytes());
        assert_eq!(held.as_deref(), Some(&b"agent-a"[..]), "{key}");
    }
}

#[test]
fn options_that_are_not_taken_are_errors_and_set_nothing() {
    let dir = TempDir::new("options");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);
    let unsupported = "-ERR SET options other than NX, XX, IFEQ and ONCE, and GET with NX or IFEQ, \
                       are not supported";

    for (options, error) in [
        (&["IFEQ"][..], "-ERR syntax error"),
        (&["IFEQ", "free", "IFEQ", "free"], "-ERR syntax error"),
        (&["IFEQ", "free", "GET", "GET"], "-ERR syntax error"),
        (&["GET"], unsupported),
        (&["IFEQ", "free", "EX", "10"], unsupported),
    ] {
        let mut args = vec!["SET", "task/7/owner", "agent-a"];
        args.extend(options);

        assert_eq!(ask(&mut client, &args), error, "{options:?}");
    }
    assert_eq!(ask(&mut client, &["GET", "task/7/owner"]), "nil");
    assert_eq!(ask(&mut client, &["PING"]), "+PONG");
}
