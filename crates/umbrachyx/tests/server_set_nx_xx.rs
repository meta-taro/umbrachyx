//! `SET key value NX` and `SET key value XX` over the server, as Valkey
//! takes them: `NX` sets the key only if it holds nothing, `XX` only if
//! it holds a value, as found when the write is applied. The reply is
//! `OK`, or nil if the key was not set. With `GET`, `NX` replies what
//! the key held before instead: nil if it was set, and otherwise the
//! value that was in the way.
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
            "umbrachyx-server-set-nx-xx-{}-{name}",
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
fn nx_sets_a_key_that_holds_nothing_and_no_other() {
    let dir = TempDir::new("nx");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        let set = ask(&mut client, &["SET", key, "agent-a", "NX"]);
        let not_set = ask(&mut client, &["set", key, "agent-b", "nx"]);

        assert_eq!(set, "+OK", "{key}");
        assert_eq!(not_set, "nil", "{key}");
        assert_eq!(ask(&mut client, &["GET", key]), "agent-a", "{key}");
    }
}

#[test]
fn nx_does_not_set_a_key_that_holds_the_empty_value() {
    let dir = TempDir::new("nx-empty");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        assert_eq!(ask(&mut client, &["SET", key, ""]), "+OK");

        let not_set = ask(&mut client, &["SET", key, "agent-a", "NX"]);

        assert_eq!(not_set, "nil", "{key}");
        assert_eq!(ask(&mut client, &["GET", key]), "", "{key}");
    }
}

#[test]
fn xx_sets_a_key_that_holds_a_value_and_no_other() {
    let dir = TempDir::new("xx");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        let not_set = ask(&mut client, &["SET", key, "agent-a", "XX"]);
        let held_after = ask(&mut client, &["GET", key]);
        assert_eq!(ask(&mut client, &["SET", key, "agent-b"]), "+OK");
        let set = ask(&mut client, &["set", key, "agent-c", "xx"]);

        assert_eq!(not_set, "nil", "{key}");
        assert_eq!(held_after, "nil", "{key}: XX created nothing");
        assert_eq!(set, "+OK", "{key}");
        assert_eq!(ask(&mut client, &["GET", key]), "agent-c", "{key}");
    }
}

/// With `GET` the reply is what the key held before, set or not: nil
/// says the key was set, and a value is who holds it.
#[test]
fn nx_with_get_replies_nil_if_it_set_the_key_and_what_was_in_the_way_if_not() {
    let dir = TempDir::new("nx-get");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for key in KEYS {
        let set = ask(&mut client, &["SET", key, "agent-a", "NX", "GET"]);
        let not_set = ask(&mut client, &["SET", key, "agent-b", "GET", "NX"]);

        assert_eq!(set, "nil", "{key}: it held nothing, so it was set");
        assert_eq!(not_set, "agent-a", "{key}: not set, and this is why");
        assert_eq!(ask(&mut client, &["GET", key]), "agent-a", "{key}");
    }
}

/// Sent without waiting for replies, each `SET` finds the key as the
/// ones before it on the connection left it.
#[test]
fn pipelined_sets_find_the_key_as_the_ones_before_them_left_it() {
    const TIMES: usize = 50;
    let dir = TempDir::new("pipelined");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);

    for table in ["task", "lease", "cache"] {
        let mut requests = Vec::new();
        for n in 0..TIMES {
            let key = format!("{table}/{n}/owner");
            requests.extend(command(&["SET", &key, "early", "XX"]));
            requests.extend(command(&["SET", &key, "agent-a", "NX"]));
            requests.extend(command(&["SET", &key, "agent-b", "NX"]));
            requests.extend(command(&["SET", &key, "agent-a, working", "XX"]));
            requests.extend(command(&["GET", &key]));
        }
        client.write_all(&requests).expect("sends");

        for n in 0..TIMES {
            let replies: Vec<String> = (0..5).map(|_| read_reply(&mut client)).collect();
            let expected = ["nil", "+OK", "nil", "+OK", "agent-a, working"];
            assert_eq!(replies, expected, "{table} {n}");
        }
    }
}

/// Every client found the key holding nothing and tries to create it.
/// Whichever `SET` is applied first does, so every other client is told
/// nil, on any kind of table.
#[test]
fn of_clients_racing_to_create_one_key_exactly_one_is_answered_ok() {
    let dir = TempDir::new("race");
    let (_committer, address) = serve(dir.store());
    let mut reader = connect(address);

    for table in ["task", "lease", "cache"] {
        for round in 0..ROUNDS {
            let key = format!("{table}/{round}/owner");
            let barrier = Arc::new(Barrier::new(CLIENTS));
            let clients: Vec<_> = (0..CLIENTS)
                .map(|n| {
                    let (barrier, key) = (Arc::clone(&barrier), key.clone());
                    thread::spawn(move || {
                        let mut client = connect(address);
                        let mine = format!("agent-{n}");
                        barrier.wait();
                        (ask(&mut client, &["SET", &key, &mine, "NX"]), mine)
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
            assert_eq!(winners.len(), 1, "{key}: {answers:?}");
            let others = answers.iter().filter(|(reply, _)| reply == "nil").count();
            assert_eq!(others, CLIENTS - 1, "{key}: {answers:?}");
            assert_eq!(&ask(&mut reader, &["GET", &key]), winners[0]);
        }
    }
}

#[test]
fn a_key_created_with_nx_is_there_after_a_restart() {
    let dir = TempDir::new("restart");
    let (committer, address) = serve(dir.store());
    let mut client = connect(address);
    for key in KEYS {
        assert_eq!(ask(&mut client, &["SET", key, "agent-a", "NX"]), "+OK");
    }

    drop(committer.stop());
    let store = dir.open();

    for key in KEYS {
        let held = store.get(BRANCH, key.as_bytes());
        assert_eq!(held.as_deref(), Some(&b"agent-a"[..]), "{key}");
    }
}

/// The conditions exclude each other, as in Valkey, and nothing that
/// was refused is set: neither a key that holds nothing nor one that
/// holds a value.
#[test]
fn conditions_given_together_and_options_not_taken_are_errors_and_set_nothing() {
    let dir = TempDir::new("options");
    let (_committer, address) = serve(dir.store());
    let mut client = connect(address);
    let unsupported = "-ERR SET options other than NX, XX, IFEQ and ONCE, and GET with NX or IFEQ, \
                       are not supported";

    assert_eq!(ask(&mut client, &["SET", "task/8/owner", "agent-b"]), "+OK");

    for (options, error) in [
        (&["NX", "XX"][..], "-ERR syntax error"),
        (&["XX", "NX"], "-ERR syntax error"),
        (&["NX", "IFEQ", "free"], "-ERR syntax error"),
        (&["IFEQ", "free", "NX"], "-ERR syntax error"),
        (&["XX", "IFEQ", "free"], "-ERR syntax error"),
        (&["IFEQ", "free", "XX"], "-ERR syntax error"),
        (&["NX", "GET", "XX"], "-ERR syntax error"),
        (&["NX", "NX"], "-ERR syntax error"),
        (&["XX", "GET"], unsupported),
        (&["GET", "XX"], unsupported),
        (&["GET"], unsupported),
        (&["NX", "EX", "10"], unsupported),
        (&["PX", "10", "NX"], unsupported),
        (&["XX", "KEEPTTL"], unsupported),
    ] {
        for (key, held) in [("task/7/owner", "nil"), ("task/8/owner", "agent-b")] {
            let mut args = vec!["SET", key, "agent-a"];
            args.extend(options);

            assert_eq!(ask(&mut client, &args), error, "{options:?}");
            assert_eq!(ask(&mut client, &["GET", key]), held, "{options:?}");
        }
    }
    assert_eq!(ask(&mut client, &["PING"]), "+PONG");
}
