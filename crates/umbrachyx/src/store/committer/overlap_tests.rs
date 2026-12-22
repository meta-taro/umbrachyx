//! A group applied while the next is synced: answered before that sync
//! ends, and never taken ahead of a group whose writes it reads.
//!
//! The log's syncs wait at a gate the test opens one at a time, so the
//! test can queue a write while the group before it is on its way to
//! the disk, and know which group it lands in.

use std::io;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::{Committer, Pending};
use crate::log::{Edit, Storage, SyncElsewhere};
use crate::store::{
    CommitRequest, Expected, Holds, MAIN_BRANCH, Provenance, Store, StoreError, SystemClock,
};

/// Far longer than a group takes.
const WITHIN: Duration = Duration::from_secs(5);

#[derive(Default)]
struct GateState {
    bytes: Vec<u8>,
    is_closed: bool,
    entered: usize,
    allowed: usize,
    /// The sync that fails, counted from the gate's closing.
    failing: Option<usize>,
}

/// Where the log's syncs wait once it is closed, each until the test
/// lets that many through.
#[derive(Clone, Default)]
struct Gate(Arc<(Mutex<GateState>, Condvar)>);

impl Gate {
    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn close(&self) {
        self.lock().is_closed = true;
    }

    fn sync(&self) -> io::Result<()> {
        let mut state = self.lock();
        if !state.is_closed {
            return Ok(());
        }
        state.entered += 1;
        let ticket = state.entered;
        self.0.1.notify_all();
        while state.allowed < ticket {
            state = self.0.1.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        if state.failing == Some(ticket) {
            return Err(io::Error::other("the sync the test fails"));
        }
        Ok(())
    }

    /// Fails the sync counted `ticket` from the gate's closing.
    fn fail(&self, ticket: usize) {
        self.lock().failing = Some(ticket);
    }

    /// Waits until `count` syncs have come to the gate.
    fn wait_entered(&self, count: usize) {
        let since = Instant::now();
        let mut state = self.lock();
        while state.entered < count {
            assert!(since.elapsed() < WITHIN, "sync {count} never came");
            state = self
                .0
                .1
                .wait_timeout(state, Duration::from_millis(10))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Lets the first `count` syncs through.
    fn allow(&self, count: usize) {
        self.lock().allowed = count;
        self.0.1.notify_all();
    }
}

/// A log in memory whose syncs wait at the gate: on the writer's
/// thread, or, `elsewhere`, on the thread a sync is handed to.
struct Gated {
    gate: Gate,
    elsewhere: bool,
}

impl Storage for Gated {
    fn read_all(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.gate.lock().bytes.clone())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.gate.lock().bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        self.gate.sync()
    }

    fn sync_elsewhere(&self) -> Option<SyncElsewhere> {
        if !self.elsewhere {
            return None;
        }
        let gate = self.gate.clone();
        Some(Box::new(move || gate.sync()))
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        let len = usize::try_from(len).expect("fits");
        self.gate.lock().bytes.truncate(len);
        Ok(())
    }
}

fn committer(elsewhere: bool) -> (Committer<Gated, SystemClock>, Gate) {
    let gate = Gate::default();
    let storage = Gated {
        gate: gate.clone(),
        elsewhere,
    };
    let committer = Committer::start(Store::open(storage, SystemClock).expect("opens"));
    gate.close();
    (committer, gate)
}

fn set(key: &str, value: &str) -> Vec<Edit> {
    vec![Edit {
        key: key.as_bytes().to_vec(),
        value: Some(value.as_bytes().to_vec()),
    }]
}

fn by() -> Provenance {
    Provenance {
        who: "overlap".to_owned(),
        why: "trial".to_owned(),
        approved_by: None,
    }
}

fn once(key: &str, value: &str) -> CommitRequest {
    CommitRequest {
        branch: MAIN_BRANCH.to_owned(),
        edits: set(key, value),
        provenance: by(),
        once: Some("the-same-write".to_owned()),
    }
}

/// The answer once it comes, or `None` if it has not within `WITHIN`.
fn answer_of(pending: &mut Pending) -> Option<Result<super::super::CommitId, StoreError>> {
    let since = Instant::now();
    while since.elapsed() < WITHIN {
        if let Some(answer) = pending.poll() {
            return Some(answer);
        }
        thread::sleep(Duration::from_millis(1));
    }
    None
}

fn both_ways(test: impl Fn(bool)) {
    test(false);
    test(true);
}

#[test]
fn a_group_is_answered_and_read_while_the_next_is_still_being_synced() {
    both_ways(|elsewhere| {
        let (committer, gate) = committer(elsewhere);
        let writer = committer.writer();
        let reader = committer.reader();
        let mut first = writer.send(MAIN_BRANCH, set("k", "1"), by());
        let writing = {
            let writer = writer.clone();
            thread::spawn(move || writer.write_queued())
        };
        gate.wait_entered(1);
        let mut second = writer.send(MAIN_BRANCH, set("k", "2"), by());
        gate.allow(1);
        gate.wait_entered(2);

        let first_answer = answer_of(&mut first);
        let read_meanwhile = reader.view().get(MAIN_BRANCH, b"k");
        let second_meanwhile = second.poll();
        gate.allow(2);
        writing.join().expect("writes");

        assert!(matches!(first_answer, Some(Ok(_))), "{first_answer:?}");
        assert_eq!(read_meanwhile.as_deref(), Some(&b"1"[..]));
        assert!(second_meanwhile.is_none(), "answered before it was synced");
        assert!(matches!(answer_of(&mut second), Some(Ok(_))));
        assert_eq!(
            reader.view().get(MAIN_BRANCH, b"k").as_deref(),
            Some(&b"2"[..])
        );
    });
}

#[test]
fn a_conditional_write_right_after_a_group_sees_what_that_group_wrote() {
    both_ways(|elsewhere| {
        let (committer, gate) = committer(elsewhere);
        let writer = committer.writer();
        let first = writer.send(MAIN_BRANCH, set("k", "1"), by());
        let writing = {
            let writer = writer.clone();
            thread::spawn(move || writer.write_queued())
        };
        gate.wait_entered(1);
        let expected = Expected {
            key: b"k".to_vec(),
            holds: Holds::Value(b"1".to_vec()),
        };
        let second = writer.send_if(MAIN_BRANCH, set("k", "2"), by(), expected);
        gate.allow(2);
        writing.join().expect("writes");

        assert!(first.wait().is_ok());
        assert!(second.wait().is_ok(), "the write it expects was not seen");
        assert_eq!(
            committer.reader().view().get(MAIN_BRANCH, b"k").as_deref(),
            Some(&b"2"[..])
        );
    });
}

#[test]
fn a_conditional_write_right_after_a_group_is_refused_by_what_that_group_wrote() {
    both_ways(|elsewhere| {
        let (committer, gate) = committer(elsewhere);
        let writer = committer.writer();
        let first = writer.send(MAIN_BRANCH, set("k", "1"), by());
        let writing = {
            let writer = writer.clone();
            thread::spawn(move || writer.write_queued())
        };
        gate.wait_entered(1);
        let expected = Expected {
            key: b"k".to_vec(),
            holds: Holds::Nothing,
        };
        let second = writer.send_if(MAIN_BRANCH, set("k", "2"), by(), expected);
        gate.allow(2);
        writing.join().expect("writes");

        assert!(first.wait().is_ok());
        assert!(
            matches!(second.wait(), Err(StoreError::NotEqual { .. })),
            "won against a key the group before had written"
        );
    });
}

#[test]
fn a_write_sent_again_right_after_its_group_is_answered_with_the_same_commit() {
    both_ways(|elsewhere| {
        let (committer, gate) = committer(elsewhere);
        let writer = committer.writer();
        let first = writer.send_request(once("k", "1"), None);
        let writing = {
            let writer = writer.clone();
            thread::spawn(move || writer.write_queued())
        };
        gate.wait_entered(1);
        let again = writer.send_request(once("k", "1"), None);
        gate.allow(2);
        writing.join().expect("writes");

        let first = first.wait().expect("written");
        let again = again.wait().expect("answered");
        assert_eq!(first, again, "written twice");
    });
}

#[test]
fn a_failed_sync_of_the_next_group_refuses_it_and_keeps_the_group_before() {
    both_ways(|elsewhere| {
        let (committer, gate) = committer(elsewhere);
        let writer = committer.writer();
        let first = writer.send(MAIN_BRANCH, set("k", "1"), by());
        let writing = {
            let writer = writer.clone();
            thread::spawn(move || writer.write_queued())
        };
        gate.wait_entered(1);
        let second = writer.send(MAIN_BRANCH, set("k", "2"), by());
        gate.fail(2);
        gate.allow(2);
        writing.join().expect("writes");

        assert!(first.wait().is_ok());
        assert!(second.wait().is_err(), "answered a write the disk refused");
        assert_eq!(
            committer.reader().view().get(MAIN_BRANCH, b"k").as_deref(),
            Some(&b"1"[..])
        );
        let after = writer.commit(MAIN_BRANCH, set("k", "3"), by());
        assert!(after.is_err(), "the log took more after a failed sync");
    });
}
