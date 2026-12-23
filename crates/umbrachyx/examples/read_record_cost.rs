//! What recording reads costs: `GET`s over the Redis protocol to a server
//! in this process, on the loopback, from a connection without `AUTH` and
//! from one that sent a token, whose every read is recorded; and how long
//! a durable `SET` takes to be answered while another connection reads
//! under a token as fast as it can, against while nothing reads.
//!
//! `cargo run --release --example read_record_cost [-- <gets> <sets> <pace>]`
//!
//! With `<pace>`, the connection that reads while `SET`s are timed sends
//! that many `GET`s a second, a hundred at a time; without it, or with 0,
//! as many as it can.
//!
//! The log is a file under the temp dir, synced as the server syncs it.
//! GETs are sent 100 at a time and answered together; each `SET` waits
//! for its answer. Prints GETs a second for each connection, and the
//! 50th and 99th percentile of one `SET`'s answer in microseconds. The
//! same program runs on a build from before reads were recorded, where
//! it measures the GETs the same way. Record the machine with the
//! output. The data is synthetic.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use biscuit_auth::KeyPair;
use umbrachyx::capability::{self, Grant, Operation};
use umbrachyx::log::{Edit, FileStorage};
use umbrachyx::server::Server;
use umbrachyx::store::{Committer, MAIN_BRANCH, Provenance, Store, SystemClock};

const BRANCH: &str = "agent/bench";
const KEYS: usize = 10_000;
const PIPELINE: usize = 100;
const DEFAULT_GETS: usize = 400_000;
const DEFAULT_SETS: usize = 2_000;

fn main() {
    let mut args = std::env::args().skip(1);
    let gets: usize = args
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(DEFAULT_GETS);
    let sets: usize = args
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(DEFAULT_SETS);
    let pace: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("umbrachyx-read-record-cost-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("creates the dir");
    let root = KeyPair::new();
    let address = serve(&dir, &root);
    let token = token(&root);

    let without = gets_a_second(address, None, gets);
    let with = gets_a_second(address, Some(&token), gets);
    println!("GET without AUTH: {without:.0}/s");
    println!("GET under a token, recorded: {with:.0}/s");

    let (alone_p50, alone_p99) = set_latency(address, sets);
    let reading = Arc::new(AtomicBool::new(true));
    let reader = {
        let reading = Arc::clone(&reading);
        let token = token.clone();
        thread::spawn(move || {
            let mut client = Client::connect(address, Some(&token));
            let pause = (pace > 0).then(|| Duration::from_secs(1) * PIPELINE as u32 / pace as u32);
            while reading.load(Ordering::Relaxed) {
                client.gets(PIPELINE);
                if let Some(pause) = pause {
                    thread::sleep(pause);
                }
            }
        })
    };
    thread::sleep(Duration::from_millis(200));
    let (busy_p50, busy_p99) = set_latency(address, sets);
    reading.store(false, Ordering::Relaxed);
    reader.join().expect("the reader ends");
    println!("SET answered, nothing reading: p50 {alone_p50} us, p99 {alone_p99} us");
    let pace = if pace == 0 {
        "as fast as it can".to_owned()
    } else {
        format!("{pace} GETs/s")
    };
    println!("SET answered, a token reading {pace}: p50 {busy_p50} us, p99 {busy_p99} us");
    let _ = std::fs::remove_dir_all(&dir);
}

fn serve(dir: &std::path::Path, root: &KeyPair) -> std::net::SocketAddr {
    let storage = FileStorage::open(&dir.join("log")).expect("opens the log");
    let mut store = Store::open(storage, SystemClock).expect("opens the store");
    let by = Provenance {
        who: "bench".to_owned(),
        why: "fill".to_owned(),
        approved_by: None,
    };
    let edits = (0..KEYS)
        .map(|n| Edit {
            key: key(n).into_bytes(),
            value: Some(format!("{n:08}").into_bytes()),
        })
        .collect();
    store.commit(MAIN_BRANCH, edits, by).expect("fills");
    store.create_branch(BRANCH, MAIN_BRANCH).expect("branches");
    // Kept for as long as the process runs.
    let committer = Box::leak(Box::new(Committer::start(store)));
    let server = Server::new(BRANCH, committer.writer(), committer.reader())
        .expect("serves")
        .public_key(root.public());
    let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
    let address = listener.local_addr().expect("an address");
    thread::spawn(move || server.serve(listener));
    address
}

fn key(n: usize) -> String {
    format!("player/{n:05}/gems")
}

fn token(root: &KeyPair) -> String {
    let token = capability::issue(
        root,
        &Grant {
            operations: &[Operation::Read, Operation::Write],
            key_prefix: "player/",
            columns: &["gems"],
            purpose: "bench",
            expires: SystemTime::now() + Duration::from_secs(3600),
            subject: "agent:bench",
            branch: BRANCH,
        },
    )
    .expect("issues");
    capability::to_text(&token).expect("prints")
}

fn gets_a_second(address: std::net::SocketAddr, token: Option<&str>, gets: usize) -> f64 {
    let mut client = Client::connect(address, token);
    client.gets(PIPELINE * 10);
    let started = Instant::now();
    for _ in 0..gets / PIPELINE {
        client.gets(PIPELINE);
    }
    gets as f64 / started.elapsed().as_secs_f64()
}

fn set_latency(address: std::net::SocketAddr, sets: usize) -> (u64, u64) {
    let mut client = Client::connect(address, None);
    let mut took: Vec<u64> = (0..sets)
        .map(|n| {
            let started = Instant::now();
            client.send(&[&["SET", &key(n % KEYS), "1"]]);
            client.replies(1);
            started.elapsed().as_micros() as u64
        })
        .collect();
    took.sort_unstable();
    (took[took.len() / 2], took[took.len() * 99 / 100])
}

struct Client {
    stream: TcpStream,
    reader: BufReader<TcpStream>,
    next: usize,
}

impl Client {
    fn connect(address: std::net::SocketAddr, token: Option<&str>) -> Self {
        let stream = TcpStream::connect(address).expect("connects");
        stream.set_nodelay(true).expect("no delay");
        let reader = BufReader::new(stream.try_clone().expect("clones"));
        let mut client = Self {
            stream,
            reader,
            next: 0,
        };
        if let Some(token) = token {
            client.send(&[&["AUTH", token]]);
            client.replies(1);
        }
        client
    }

    fn gets(&mut self, count: usize) {
        let keys: Vec<String> = (0..count)
            .map(|_| {
                self.next = (self.next + 7_919) % KEYS;
                key(self.next)
            })
            .collect();
        let commands: Vec<[&str; 2]> = keys.iter().map(|key| ["GET", key.as_str()]).collect();
        let commands: Vec<&[&str]> = commands.iter().map(|c| &c[..]).collect();
        self.send(&commands);
        self.replies(count);
    }

    fn send(&mut self, commands: &[&[&str]]) {
        let mut bytes = Vec::new();
        for args in commands {
            bytes.extend_from_slice(format!("*{}\r\n", args.len()).as_bytes());
            for arg in *args {
                bytes.extend_from_slice(format!("${}\r\n{arg}\r\n", arg.len()).as_bytes());
            }
        }
        self.stream.write_all(&bytes).expect("sends");
    }

    /// Reads `count` replies, each a line or a bulk string, and fails on
    /// an error.
    fn replies(&mut self, count: usize) {
        let mut line = String::new();
        for _ in 0..count {
            line.clear();
            self.reader.read_line(&mut line).expect("reads");
            assert!(!line.starts_with('-'), "refused: {line}");
            if let Some(len) = line.strip_prefix('$') {
                let len: i64 = len.trim().parse().expect("a length");
                if len >= 0 {
                    let mut value = vec![0; len as usize + 2];
                    self.reader.read_exact(&mut value).expect("reads");
                }
            }
        }
    }
}
