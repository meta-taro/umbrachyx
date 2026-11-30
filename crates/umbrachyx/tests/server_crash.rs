//! Kill the server while clients write to it over the Redis protocol, and
//! check that every SET it acknowledged is there after it restarts.
//!
//! Each round starts `umbrachyx serve`, lets clients write, kills the server
//! with SIGKILL (TerminateProcess on Windows) a pseudo-random time after the
//! round's first acknowledged write, and
//! reopens the log with its key file, as the server does. Half the clients send one SET at a time; the other half
//! pipeline several, so writes that share a sync are cut too. A client keeps
//! a write only once it has read the `+OK` for it.
//!
//! Like the log's crash test, this does not simulate a power cut: a killed
//! process loses nothing the kernel already holds. It checks that the server
//! answers only after the write is durable, end to end.
//!
//! `cargo test --release --test server_crash -- --ignored` runs the full 100
//! rounds; `UMBRACHYX_SERVER_CRASH_ROUNDS` overrides the count. Run it in
//! release mode: the log grows every round and the server replays all of it
//! when it starts, which in a debug build makes the full run take hours.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use umbrachyx::keys::{FileKeyStorage, KeyStorage, Keys};
use umbrachyx::log::FileStorage;
use umbrachyx::store::{MAIN_BRANCH, Store, SystemClock};
use umbrachyx::tree::Bytes;

const BRANCH: &str = "bench";
const ROUNDS_ENV: &str = "UMBRACHYX_SERVER_CRASH_ROUNDS";
const QUICK_ROUNDS: u32 = 3;
const FULL_ROUNDS: u32 = 100;
const CLIENTS: usize = 16;
/// SETs a pipelining client sends before reading their replies.
const PIPELINE: usize = 16;
const MIN_KILL_DELAY_MILLIS: u64 = 20;
const MAX_KILL_DELAY_MILLIS: u64 = 300;
const SEED: u64 = 0x5EED_0002;
/// How long a put answered before the disk may wait for it: short beside
/// the time until the kill, so that some are on disk by then and some
/// are not.
const SYNC_EVERY_MILLIS: &str = "20";
/// The table every key here is in.
const TABLE: &str = "round";
/// The log grows every round and the server replays all of it before it
/// listens, which by the last rounds takes seconds on a slow CI runner.
const START_TIMEOUT: Duration = Duration::from_secs(120);
const START_WAIT: Duration = Duration::from_millis(25);
/// How long a round waits for its first acknowledged write before it
/// kills the server anyway. The delay to the kill is counted from that
/// write: counted from the start, a slow machine was killed before it had
/// acknowledged anything in any round, and the test proved nothing.
const FIRST_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const FIRST_WRITE_WAIT: Duration = Duration::from_millis(1);

/// SplitMix64, so the kill delays repeat for a given seed with no dependency.
fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A fresh directory per run, removed when it ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "umbrachyx-server-crash-{}-{name}",
            std::process::id()
        ));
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
        // Best effort: a leftover directory in the temp dir harms nothing.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn umbrachyx(log: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_umbrachyx"));
    command
        .args(args)
        .env("UMBRACHYX_DB", log)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// The port a server says it serves on, once it has said the whole
/// line: its error output may be read while the line is being written.
fn serving_port(said: &str) -> Option<u16> {
    said.split_inclusive('\n')
        .filter(|line| line.starts_with("serving ") && line.ends_with('\n'))
        .find_map(|line| line.trim_end().rsplit_once(':')?.1.parse().ok())
}

/// Kills the server when dropped, so a failed round leaves no process.
struct Server(Child);

impl Server {
    fn kill(mut self) {
        self.0.kill().expect("kills the server");
        self.0.wait().expect("reaps the server");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // Already reaped after `kill`; otherwise best effort while failing.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts the server on a port the system chooses, its error output
/// going to `errors`, and waits until it says there which port it
/// holds: naming a free port first would let another test be handed the
/// same one. A server that exits or never says fails the round with
/// what it wrote.
fn start_server(log: &Path, errors: &Path) -> (Server, u16) {
    let error_file = File::create(errors).expect("creates the error file");
    let mut server = Server(
        umbrachyx(
            log,
            &[
                "serve",
                BRANCH,
                "--port",
                "0",
                "--sync-every",
                SYNC_EVERY_MILLIS,
            ],
        )
        .stderr(error_file)
        .spawn()
        .expect("starts the server"),
    );
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        let said = std::fs::read_to_string(errors).unwrap_or_default();
        if let Some(port) = serving_port(&said) {
            return (server, port);
        }
        if let Some(status) = server.0.try_wait().expect("checks the server") {
            panic!("the server exited with {status}: {said}");
        }
        thread::sleep(START_WAIT);
    }
    panic!(
        "the server did not say where it serves within {:?}: {}",
        started.elapsed(),
        std::fs::read_to_string(errors).unwrap_or_default()
    );
}

fn set(key: &str, value: &str) -> Vec<u8> {
    format!(
        "*3\r\n$3\r\nSET\r\n${}\r\n{key}\r\n${}\r\n{value}\r\n",
        key.len(),
        value.len()
    )
    .into_bytes()
}

/// Writes until the server goes away; returns the writes it acknowledged,
/// and says so once it has one.
fn client(
    port: u16,
    round: u32,
    client: usize,
    pause: Duration,
    has_written: &AtomicBool,
) -> Vec<(String, String)> {
    let mut acknowledged = Vec::new();
    let Ok(stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return acknowledged;
    };
    let mut writer = stream.try_clone().expect("clones the stream");
    let mut replies = BufReader::new(stream);
    let depth = if client.is_multiple_of(2) {
        1
    } else {
        PIPELINE
    };
    let mut line = String::new();
    for batch in 0.. {
        let writes: Vec<_> = (0..depth)
            .map(|n| {
                let seq = batch * depth + n;
                (
                    format!("round/{round}/client/{client}/{seq}"),
                    format!("{round}-{client}-{seq}"),
                )
            })
            .collect();
        let request: Vec<u8> = writes.iter().flat_map(|(k, v)| set(k, v)).collect();
        if writer.write_all(&request).is_err() {
            return acknowledged;
        }
        for write in writes {
            line.clear();
            match replies.read_line(&mut line) {
                Ok(_) if line == "+OK\r\n" => {
                    acknowledged.push(write);
                    has_written.store(true, Ordering::Relaxed);
                }
                // Killed mid-reply, or never answered: not acknowledged.
                _ => return acknowledged,
            }
        }
        thread::sleep(pause);
    }
    acknowledged
}

fn rounds() -> u32 {
    std::env::var(ROUNDS_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(FULL_ROUNDS)
}

/// What a table promises of a write that was acknowledged.
#[derive(Clone, Copy, PartialEq)]
enum Promise {
    /// It is there after any failure.
    Kept,
    /// It may be lost, with every write the same client had acknowledged
    /// after it: a plain-async table.
    KeptUpToSomeMoment,
}

impl Promise {
    /// How long a client waits between its requests. Writes that wait
    /// for no sync come by the tens of thousands in a round, and a
    /// hundred rounds of them are all kept and all read back: paced,
    /// the kill still falls between two syncs of what is held.
    fn pause(self) -> Duration {
        match self {
            Self::Kept => Duration::ZERO,
            Self::KeptUpToSomeMoment => Duration::from_millis(1),
        }
    }
}

fn kill_rounds(name: &str, rounds: u32, promise: Promise) {
    let dir = TempDir::new(name);
    if promise == Promise::KeptUpToSomeMoment {
        let declared = umbrachyx(
            &dir.log(),
            &[
                "table",
                TABLE,
                "plain-async",
                "--who",
                "test",
                "--why",
                "it may lose its last writes",
            ],
        )
        .status()
        .expect("runs");
        assert!(declared.success(), "declares the table");
    }
    let created = umbrachyx(&dir.log(), &["branch", BRANCH, "--from", MAIN_BRANCH])
        .status()
        .expect("runs");
    assert!(created.success(), "creates the branch");
    let mut random = SEED;
    let mut acknowledged = Vec::new();
    let mut lost = 0;
    // What each round saw, said if the rounds prove nothing.
    let mut seen = Vec::new();

    for round in 0..rounds {
        let span = MAX_KILL_DELAY_MILLIS - MIN_KILL_DELAY_MILLIS;
        let delay = MIN_KILL_DELAY_MILLIS + next_random(&mut random) % span;
        let (server, port) = start_server(&dir.log(), &dir.0.join("serve.err"));
        let has_written = Arc::new(AtomicBool::new(false));
        let clients: Vec<_> = (0..CLIENTS)
            .map(|n| {
                let has_written = Arc::clone(&has_written);
                thread::spawn(move || client(port, round, n, promise.pause(), &has_written))
            })
            .collect();
        let started = Instant::now();
        while !has_written.load(Ordering::Relaxed) && started.elapsed() < FIRST_WRITE_TIMEOUT {
            thread::sleep(FIRST_WRITE_WAIT);
        }
        thread::sleep(Duration::from_millis(delay));
        server.kill();
        let by_client: Vec<Vec<(String, String)>> = clients
            .into_iter()
            .map(|handle| handle.join().expect("client finishes"))
            .collect();

        let storage = FileStorage::open(&dir.log()).expect("opens storage");
        let mut keys_path = dir.log().into_os_string();
        keys_path.push(".keys");
        let key_storage: Box<dyn KeyStorage + Send> =
            Box::new(FileKeyStorage::new(Path::new(&keys_path)));
        let keys = Keys::open(key_storage).unwrap_or_else(|e| {
            panic!("round {round} (seed {SEED:#x}): the key file fails to open: {e}")
        });
        let store = Store::open_sealed(storage, keys, SystemClock).unwrap_or_else(|e| {
            panic!("round {round} (seed {SEED:#x}): the store fails to open: {e}")
        });
        let lost_before = lost;
        let kept_before = acknowledged.len();
        for writes in by_client {
            // What is kept of a client's writes, in the order they were
            // acknowledged: all of them, or all up to some moment.
            let kept = match promise {
                Promise::Kept => writes.len(),
                Promise::KeptUpToSomeMoment => writes
                    .iter()
                    .position(|(key, _)| store.get(BRANCH, key.as_bytes()).is_none())
                    .unwrap_or(writes.len()),
            };
            for (key, _) in &writes[kept..] {
                assert_eq!(
                    store.get(BRANCH, key.as_bytes()),
                    None,
                    "round {round} (seed {SEED:#x}): {key} is there without a write before it"
                );
            }
            lost += writes.len() - kept;
            acknowledged.extend(writes.into_iter().take(kept));
        }
        seen.push(format!(
            "round {round}: killed {delay} ms after the first answer, {} answered writes kept, {} lost",
            acknowledged.len() - kept_before,
            lost - lost_before
        ));
        // Those of this round, and every one an earlier round kept.
        for (key, value) in &acknowledged {
            assert_eq!(
                store.get(BRANCH, key.as_bytes()),
                Some(Bytes::from(value.as_bytes())),
                "round {round} (seed {SEED:#x}): acknowledged {key} is missing or wrong"
            );
        }
    }
    assert!(
        !acknowledged.is_empty(),
        "no write was ever kept; the test proved nothing ({})",
        seen.join("; ")
    );
    println!(
        "{rounds} rounds, {} acknowledged SETs kept, {lost} lost with the writes after them",
        acknowledged.len()
    );
}

#[test]
fn quick_kill_the_server_during_writes() {
    kill_rounds("quick", QUICK_ROUNDS, Promise::Kept);
}

/// A plain-async table: a client's writes that are there after the kill
/// are the first so many it had acknowledged, and what one round kept
/// the next still holds.
#[test]
fn quick_kill_the_server_during_writes_answered_before_the_disk() {
    kill_rounds("quick-early", QUICK_ROUNDS, Promise::KeptUpToSomeMoment);
}

#[test]
#[ignore = "100 rounds; run with --ignored"]
fn kill_the_server_during_writes_answered_before_the_disk() {
    kill_rounds("full-early", rounds(), Promise::KeptUpToSomeMoment);
}

#[test]
#[ignore = "100 rounds; run with --ignored"]
fn kill_the_server_during_writes() {
    kill_rounds("full", rounds(), Promise::Kept);
}
