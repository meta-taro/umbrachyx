//! `SET key value ONCE id` over the server: a client whose reply never
//! came sends the same `SET` with the same `id` again, and is answered
//! `OK` with nothing written twice. Another value under the same `id`
//! is refused. `ONCE` goes with `NX`, `XX` and `IFEQ`, and a resend of a
//! conditional `SET` that was made is answered `OK` although the key no
//! longer holds what its condition asked for. Tables that keep no
//! history take no `ONCE`.
//!
//! The data is synthetic: tasks that agents claim, and leases.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde_json::Value;
use umbrachyx::log::{Engine, FileStorage};
use umbrachyx::server::Server;
use umbrachyx::store::{Committer, MAIN_BRANCH, Provenance, Store, SystemClock};

const BRANCH: &str = "agents";
const ONCE: &str = "7d1e2f3a-0b4c-4d5e-8f60-718293a4b5c6";

type FileStore = Store<FileStorage, SystemClock>;

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "umbrachyx-server-once-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn open(&self) -> FileStore {
        let storage = FileStorage::open(&self.0.join("log")).expect("opens file");
        Store::open(storage, SystemClock).expect("opens store")
    }

    /// A store with `lease` declared plain and `BRANCH` made from main.
    fn store(&self) -> FileStore {
        let mut store = self.open();
        let provenance = Provenance {
            who: "test".to_owned(),
            why: "it needs no past".to_owned(),
            approved_by: None,
        };
        store
            .declare_table(b"lease", Engine::Plain, provenance)
            .expect("declares");
        store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
        store
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn serve(store: FileStore) -> (Committer<FileStorage, SystemClock>, SocketAddr) {
    let committer = Committer::start(store);
    let server = Server::new(BRANCH, committer.writer(), committer.reader())
        .expect("serves a branch")
        .threads(1)
        .sync_every(Duration::from_millis(20));
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = listener.local_addr().expect("has an address");
    thread::spawn(move || server.serve(listener));
    (committer, address)
}

fn command(args: &[&str]) -> Vec<u8> {
    let mut bytes = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        bytes.extend_from_slice(format!("${}\r\n{arg}\r\n", arg.len()).as_bytes());
    }
    bytes
}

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

/// One reply: a status or an error as sent, `nil`, or a bulk string.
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

/// How many commits the branch served holds.
fn commits(client: &mut TcpStream) -> usize {
    let log: Value = serde_json::from_str(&ask(client, &["UMBRA.LOG", BRANCH])).expect("JSON");
    log["commits"].as_array().expect("lists commits").len()
}

#[test]
fn a_set_sent_again_with_its_once_is_written_once() {
    let dir = TempDir::new("resend");
    let (_committer, address) = serve(dir.store());
    let mut client = TcpStream::connect(address).expect("connects");

    let first = ask(
        &mut client,
        &["SET", "task/7/owner", "agent-a", "ONCE", ONCE],
    );
    let again = ask(
        &mut client,
        &["set", "task/7/owner", "agent-a", "once", ONCE],
    );

    assert_eq!(first, "+OK");
    assert_eq!(again, "+OK");
    assert_eq!(commits(&mut client), 1);
}

#[test]
fn a_set_sent_again_on_another_connection_is_written_once() {
    let dir = TempDir::new("connections");
    let (_committer, address) = serve(dir.store());
    let mut first = TcpStream::connect(address).expect("connects");
    let mut second = TcpStream::connect(address).expect("connects");

    let made = ask(
        &mut first,
        &["SET", "task/7/owner", "agent-a", "ONCE", ONCE],
    );
    drop(first);
    let again = ask(
        &mut second,
        &["SET", "task/7/owner", "agent-a", "ONCE", ONCE],
    );

    assert_eq!(made, "+OK");
    assert_eq!(again, "+OK");
    assert_eq!(commits(&mut second), 1);
}

#[test]
fn another_value_under_the_same_once_is_refused() {
    let dir = TempDir::new("reused");
    let (_committer, address) = serve(dir.store());
    let mut client = TcpStream::connect(address).expect("connects");
    ask(
        &mut client,
        &["SET", "task/7/owner", "agent-a", "ONCE", ONCE],
    );

    let refused = ask(
        &mut client,
        &["SET", "task/7/owner", "agent-b", "ONCE", ONCE],
    );

    assert_eq!(
        refused,
        "-ERR `once` was already used for a different write"
    );
    assert_eq!(ask(&mut client, &["GET", "task/7/owner"]), "agent-a");
    assert_eq!(commits(&mut client), 1);
}

#[test]
fn a_conditional_set_sent_again_is_answered_as_made() {
    let dir = TempDir::new("conditional");
    let (_committer, address) = serve(dir.store());
    let mut client = TcpStream::connect(address).expect("connects");

    let claimed = ask(
        &mut client,
        &["SET", "task/7/owner", "agent-a", "NX", "ONCE", ONCE],
    );
    let again = ask(
        &mut client,
        &["SET", "task/7/owner", "agent-a", "ONCE", ONCE, "NX"],
    );
    let other = ask(&mut client, &["SET", "task/7/owner", "agent-b", "NX"]);

    assert_eq!(claimed, "+OK");
    assert_eq!(again, "+OK", "the claim was this client's own");
    assert_eq!(other, "nil", "a claim without the once is turned away");
    assert_eq!(commits(&mut client), 1);
}

#[test]
fn a_bad_or_misplaced_once_is_refused() {
    let dir = TempDir::new("bad");
    let (_committer, address) = serve(dir.store());
    let mut client = TcpStream::connect(address).expect("connects");
    let too_long = "x".repeat(129);

    let missing = ask(&mut client, &["SET", "task/7/owner", "a", "ONCE"]);
    let twice = ask(
        &mut client,
        &["SET", "task/7/owner", "a", "ONCE", "x", "ONCE", "y"],
    );
    let long = ask(
        &mut client,
        &["SET", "task/7/owner", "a", "ONCE", &too_long],
    );
    let spaced = ask(
        &mut client,
        &["SET", "task/7/owner", "a", "ONCE", "two words"],
    );
    let plain = ask(&mut client, &["SET", "lease/7/holder", "a", "ONCE", ONCE]);

    assert_eq!(missing, "-ERR syntax error");
    assert_eq!(twice, "-ERR syntax error");
    assert!(
        long.starts_with("-ERR `once` must be at most 128 bytes"),
        "{long}"
    );
    assert!(
        spaced.starts_with("-ERR `once` must be visible ASCII"),
        "{spaced}"
    );
    assert!(plain.starts_with("-ERR ONCE"), "{plain}");
    assert_eq!(ask(&mut client, &["GET", "task/7/owner"]), "nil");
    assert_eq!(ask(&mut client, &["GET", "lease/7/holder"]), "nil");
}

#[test]
fn a_comparison_value_may_be_the_word_once() {
    let dir = TempDir::new("word");
    let (_committer, address) = serve(dir.store());
    let mut client = TcpStream::connect(address).expect("connects");
    ask(&mut client, &["SET", "task/7/owner", "ONCE"]);

    let swapped = ask(
        &mut client,
        &["SET", "task/7/owner", "agent-a", "IFEQ", "ONCE"],
    );

    assert_eq!(swapped, "+OK");
    assert_eq!(ask(&mut client, &["GET", "task/7/owner"]), "agent-a");
}
