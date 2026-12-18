//! `umbrachyx compact`, run as a separate process: what opening the log
//! afterwards gives back, and what is left on disk.

use std::path::PathBuf;
use std::process::{Command, Output};

/// A fresh directory per test, removed when the test ends.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("umbrachyx-compact-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("creates temp dir");
        Self(dir)
    }

    fn log(&self) -> PathBuf {
        self.0.join("log")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_umbrachyx"))
            .args(args)
            .env("UMBRACHYX_DB", self.log())
            .output()
            .expect("runs")
    }

    /// Runs and returns what it printed, failing the test if it failed.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("prints text")
    }

    fn bases(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .expect("reads the dir")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|name| name.starts_with("log.base-"))
            .collect();
        names.sort();
        names
    }

    fn log_len(&self) -> u64 {
        std::fs::metadata(self.log())
            .expect("the log is there")
            .len()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const WHO: [&str; 4] = ["--who", "ops", "--why", "test"];

fn with_who<'a>(args: &[&'a str]) -> Vec<&'a str> {
    args.iter().chain(WHO.iter()).copied().collect()
}

/// Puts each of `keys` keys `rounds` times, the last round's value being
/// the round's number.
fn overwrite(dir: &TempDir, keys: usize, rounds: usize) {
    for round in 0..rounds {
        let edits: Vec<String> = (0..keys)
            .map(|key| format!("sessions/{key}={round}"))
            .collect();
        let mut args = vec!["put"];
        args.extend(edits.iter().map(String::as_str));
        dir.ok(&args);
    }
}

#[test]
fn a_compacted_log_holds_each_keys_last_put_and_the_history_as_it_was() {
    let dir = TempDir::new("last-put");
    dir.ok(&with_who(&["table", "sessions", "plain"]));
    dir.ok(&with_who(&["commit", "main", "player/1/gems=100"]));
    overwrite(&dir, 50, 20);
    dir.ok(&["put", "--remove", "sessions/7"]);
    dir.ok(&with_who(&["commit", "main", "player/1/gems=150"]));
    let history_before = dir.ok(&["history", "main", "player/1/gems"]);
    let before = dir.log_len();

    let said = dir.ok(&["compact"]);

    assert!(said.contains("the last puts of 50 keys"), "{said}");
    assert_eq!(dir.bases().len(), 1);
    assert!(dir.log_len() < before / 10, "{} of {before}", dir.log_len());
    assert_eq!(dir.ok(&["get", "main", "sessions/3"]).trim(), "19");
    assert_eq!(dir.ok(&["get", "main", "sessions/7"]).trim(), "(absent)");
    assert_eq!(
        dir.ok(&["history", "main", "player/1/gems"]),
        history_before
    );
}

#[test]
fn a_compacted_log_goes_on_and_compacts_again_into_one_base() {
    let dir = TempDir::new("again");
    dir.ok(&with_who(&["table", "sessions", "plain"]));
    overwrite(&dir, 10, 5);
    dir.ok(&["compact"]);
    let first = dir.bases();

    overwrite(&dir, 10, 3);
    dir.ok(&with_who(&["commit", "main", "player/2/gems=5"]));
    assert_eq!(dir.ok(&["get", "main", "sessions/4"]).trim(), "2");
    dir.ok(&["compact"]);

    let second = dir.bases();
    assert_eq!(second.len(), 1, "{second:?}");
    assert_ne!(second, first);
    assert_eq!(dir.ok(&["get", "main", "sessions/4"]).trim(), "2");
    assert_eq!(dir.ok(&["get", "main", "player/2/gems"]).trim(), "5");
    assert!(dir.ok(&["compact"]).contains("nothing written since"));
}

#[test]
fn a_log_whose_base_is_gone_is_refused_not_opened_empty() {
    let dir = TempDir::new("no-base");
    dir.ok(&with_who(&["table", "sessions", "plain"]));
    overwrite(&dir, 3, 2);
    dir.ok(&["compact"]);
    for base in dir.bases() {
        std::fs::remove_file(dir.0.join(base)).expect("removes the base");
    }

    let output = dir.run(&["get", "main", "sessions/1"]);

    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("base that is not there"), "{said}");
}

#[test]
fn a_compacted_store_is_not_backed_up_into_a_copy_that_would_not_restore() {
    let dir = TempDir::new("backup");
    dir.ok(&with_who(&["table", "sessions", "plain"]));
    overwrite(&dir, 3, 2);
    dir.ok(&["compact"]);
    let place = dir.0.join("backup");
    std::fs::create_dir_all(&place).expect("makes the place");

    let output = dir.run(&["backup", place.to_str().expect("a path in text")]);

    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("compacted"), "{said}");
    // Opening the place makes its empty log; nothing is written in it,
    // and there is no manifest to say a backup is there.
    assert!(!place.join("manifest").exists());
    let log_len = std::fs::metadata(place.join("log")).map_or(0, |log| log.len());
    assert_eq!(log_len, 0);
}
