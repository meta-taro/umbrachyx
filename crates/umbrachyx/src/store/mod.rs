//! The store: the log is the truth, and commits, branches and their trees
//! are rebuilt from it.
//!
//! A commit is acknowledged once its record is synced to the log; only then
//! is it applied. Opening the store replays the log, so nothing the store
//! holds can be missing from the log.
//!
//! Every commit keeps the cells it wrote and which cells they replaced,
//! and no tree: only the head of each branch has one, and the cells
//! written last wait beside it to enter it together (see `head`). The tree of any other
//! commit is made when asked for, from the head of its branch by putting
//! back what was written since, or from nothing by replaying what was
//! written before, whichever is nearer. A tree kept per commit, or one
//! commit in so many, holds its own copy of every leaf changed since the
//! tree before it, which was most of the memory a commit cost. A branch
//! is a name for a commit, and making one copies nothing.
//!
//! Each value in the tree is a cell: the value, or a mark that it was
//! removed, and the commit that last changed it. That commit kept which
//! commit wrote the cell it replaced, and that one holds the cell, which
//! gives the change before, so the history of a key costs the number of
//! times it changed, not the number of commits.
//!
//! A table declared `Latest` is held apart, in a HAMT of current cells per
//! branch: no tree, no past on `main`, and only the cells a branch wrote
//! kept off it, for merges (see `latest`). Its writes go through the same
//! log, in the same commits.
//!
//! A store opened with a key file seals every value under its subject's key
//! as it comes in and opens it as it goes out (see `seal`), so the log and
//! the tree hold no value in the clear.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use crate::keys::{Fingerprint, KeyError, KeyStorage, Keys};
use crate::log::record::{BATCH_OVERHEAD, commit_len, edits_len};
use crate::log::{
    Branch, Commit, Edit, Engine, Erase, Log, LogError, MAX_PAYLOAD_LEN, Record, Storage, Table,
};
use crate::tree::{Bytes, Tree};

mod approvals;
pub mod backup;
mod committer;
mod export;
pub mod follow;
mod group;
mod head;
mod id;
mod inspect;
mod kept;
mod latest;
mod merge;
mod once;
mod plain;
mod reads;
#[cfg(test)]
mod reopen_tests;
mod replica;
mod replicas;
mod seal;
#[cfg(test)]
mod sealed_commit_tests;
mod siv;
mod tables;
mod unsynced;
mod view;
mod waiting;

use head::Head;
pub use head::{Entered, Entering};
use id::{ByCommit, commit_id};
use seal::{Ring, Sealer};
use tables::{Refusal, Tables};

pub use approvals::{Approved, PendingChange};
pub use committer::{Committer, HeldEarly, Pending, PendingPut, Reader, Writer};
pub use inspect::{Inspect, Review, Walk};
pub use kept::{KeptReads, MAX_READS_IN_MEMORY, ReadRecord, Walked};
pub use merge::{Conflict, Merged, Reverted, ValueChange};
pub use once::{MAX_ONCE_LEN, check as check_once};
pub use reads::{MAX_PENDING_READS_LEN, MAX_READ_LEN, READS_SYNC_WITHIN};
pub use view::View;

/// How many cells wait beside a tree while a log is replayed: the store
/// answers nobody until it is open, and the cells of many records enter
/// the tree at the cost of few. Only the newest cell of each key waits,
/// so a log over fewer keys than this puts its cells in once, at the
/// end. Cells that enter a tree of a million keys 65,536 at a time land
/// in nearly every leaf each time, and opening a log of five million
/// writes over a million keys rebuilt most of the tree 76 times: with
/// this bound it took 23% fewer instructions and peaked 4% lower
/// (`docs/decisions.md`, "Opening a log puts its cells in once").
const CELLS_WAIT_TO_OPEN: usize = 1 << 20;

/// The branch that holds live data. It exists from the start.
pub const MAIN_BRANCH: &str = "main";
/// Branch names are short labels, not data.
const MAX_BRANCH_NAME: usize = 255;
/// The shortest start of a commit id `resolve` accepts.
pub const MIN_ID_PREFIX: usize = 4;

/// Names a commit: a BLAKE3 hash of its parent, branch, provenance, time
/// and edits.
pub type CommitId = [u8; 32];

/// Where the store reads the time. Tests replace it with a clock a seed
/// controls, the same way they replace the disk.
pub trait Clock {
    /// Microseconds since the Unix epoch. May go backwards; the store never
    /// records a time earlier than one it has already recorded.
    fn now_micros(&mut self) -> u64;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_micros(&mut self) -> u64 {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
            })
    }
}

/// Who made a commit, why, and who approved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub who: String,
    pub why: String,
    pub approved_by: Option<String>,
}

/// A record read back from the log, with the ids of the commits it held.
type Replayed = (Record, Vec<CommitId>);

/// One commit asked of [`Store::commit_all`].
#[derive(Debug, Clone)]
pub struct CommitRequest {
    pub branch: String,
    pub edits: Vec<Edit>,
    pub provenance: Provenance,
    /// What the writer names this write by, so that sending it again
    /// writes nothing more (see `once`).
    pub once: Option<String>,
}

/// What a writer says a key holds: its write is made only if the key
/// holds that when the write is applied, and is refused with
/// [`StoreError::NotEqual`] otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    pub key: Vec<u8>,
    pub holds: Holds,
}

/// What a key is expected to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holds {
    /// Exactly this value. A key that holds nothing is equal to no
    /// value, the empty one included.
    Value(Vec<u8>),
    /// No value: the key was never written, or was removed, or its
    /// value was erased with its subject. A write that expects this
    /// creates the key and never overwrites it.
    Nothing,
    /// A value, whichever. A write that expects this never creates the
    /// key.
    Anything,
}

impl Holds {
    /// Whether a key that holds `held` holds what was expected.
    pub(crate) fn is_met_by(&self, held: Option<&[u8]>) -> bool {
        match self {
            Self::Value(value) => held == Some(value.as_slice()),
            Self::Nothing => held.is_none(),
            Self::Anything => held.is_some(),
        }
    }
}

/// One thing a writer asks for: a commit, or writes to tables that keep
/// no history.
pub(crate) enum Request {
    Commit(CommitRequest),
    Put(Vec<Edit>),
    /// Puts whose values are as the store holds them already: sealed by
    /// the thread that read them ([`View::held_early`]).
    SealedPut(Vec<Edit>),
    /// A commit whose values are as the store holds them already: sealed
    /// by the thread that read them ([`View::sealed_early`]).
    SealedCommit(CommitRequest),
    /// The request, only if a key holds what the writer expects: on the
    /// branch of a commit, or in a table without history for puts.
    If(Expected, Box<Request>),
}

impl Request {
    pub(crate) fn edits(&self) -> &[Edit] {
        match self {
            Self::Commit(request) | Self::SealedCommit(request) => &request.edits,
            Self::Put(edits) | Self::SealedPut(edits) => edits,
            Self::If(_, request) => request.edits(),
        }
    }

    /// The branch a commit writes; puts write none.
    fn branch(&self) -> Option<&str> {
        match self {
            Self::Commit(request) | Self::SealedCommit(request) => Some(&request.branch),
            Self::Put(_) | Self::SealedPut(_) => None,
            Self::If(_, request) => request.branch(),
        }
    }
}

/// What a request came to, before its commit has an id.
enum Outcome {
    Commit,
    Put,
    Refused(StoreError),
    /// The writer sent this write before, and it is this commit.
    Already(CommitId),
    /// The writer sent this write before in the same group: it is the
    /// group's commit at this place.
    Repeat(usize),
}

/// What a put is answered with where a commit's id would go. It never
/// leaves the committer: a put has no commit to name.
const NO_COMMIT: CommitId = [0; 32];

/// A key's value at some commit, and the commit that last changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// `None` when the change was a removal, or the value was erased.
    pub value: Option<Bytes>,
    pub changed_by: CommitId,
    /// A value was written here, and its subject has since been erased.
    pub erased: bool,
}

/// A subject erased, as the log records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Erasure {
    pub subject: Vec<u8>,
    pub provenance: Provenance,
    pub time: u64,
}

/// The last change rejected on a branch, as the log records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub head: CommitId,
    pub provenance: Provenance,
    pub time: u64,
}

/// A change approved into `main` or rejected, as the log records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub decided: Decided,
    /// The branch the change was on.
    pub branch: String,
    /// The head of the branch the decision was made on.
    pub head: CommitId,
    /// Who decided, and why.
    pub provenance: Provenance,
    pub time: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decided {
    /// With the merge into `main` it made.
    Approved(CommitId),
    Rejected,
}

#[derive(Debug, Clone)]
pub struct CommitInfo {
    pub id: CommitId,
    pub parent: Option<CommitId>,
    /// For a merge, the head of the branch merged in.
    pub merged: Option<CommitId>,
    pub branch: String,
    pub provenance: Provenance,
    pub time: u64,
    /// How many commits are before it along its first parents. Of two
    /// commits on one line, the one with fewer is the earlier.
    depth: u64,
    /// The cells this commit wrote to tables that keep their history,
    /// sorted by key, then the ones it wrote to latest-value tables,
    /// sorted by key: kept off `main` only, so a merge can tell what a
    /// branch changed. On `main` such a table keeps no past. One slice
    /// and where the second part starts, not two vectors: 24 bytes
    /// less, which brings a commit with the count `Arc` keeps from 280
    /// bytes to 248, within the allocator's 256-byte class, not its 320.
    cells: Box<[Written]>,
    latest_from: u32,
}

/// A cell a commit wrote, and what it replaced on its branch.
#[derive(Debug, Clone)]
struct Written {
    key: Bytes,
    cell: Bytes,
    /// Not set while the cell waits beside its branch's tree as the
    /// first of its key there: it replaced whatever the tree holds, and
    /// that is noted when the cells go in (see `head`).
    before: OnceLock<Before>,
}

/// What a cell replaced on its branch.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Before {
    /// The key had no cell.
    Nothing,
    /// This cell: how a latest-value table's cell is kept, since no
    /// commit holds the cells of such a table on `main`.
    Cell(Bytes),
    /// The cell this commit wrote to the key, which the commit holds.
    WrittenBy(CommitId),
}

impl Written {
    /// The cell this one replaced, where the commit keeps the cell
    /// itself: in a latest-value table.
    fn replaced_cell(&self) -> Option<&Bytes> {
        match self.before.get() {
            Some(Before::Cell(cell)) => Some(cell),
            _ => None,
        }
    }
}

impl CommitInfo {
    /// The cells this commit wrote to tables that keep their history,
    /// sorted by key.
    fn history_cells(&self) -> &[Written] {
        &self.cells[..self.latest_from as usize]
    }

    /// The cells it wrote to latest-value tables off `main`, sorted by
    /// key.
    fn latest_cells(&self) -> &[Written] {
        &self.cells[self.latest_from as usize..]
    }

    fn written(&self, key: &[u8]) -> Option<&Written> {
        let written = self.history_cells();
        written
            .binary_search_by(|written| (*written.key).cmp(key))
            .ok()
            .map(|index| &written[index])
    }
}

#[derive(Debug)]
pub enum StoreError {
    Log(LogError),
    UnknownBranch(String),
    UnknownCommit(CommitId),
    /// The commit is not in the branch's history.
    NotOnBranch(CommitId),
    /// Names no branch or commit.
    UnknownName(String),
    /// The start of an id that more than one commit has.
    AmbiguousName(String),
    /// `name` steps back further along `branch` than its `commits` reach.
    TooFarBack {
        name: String,
        branch: String,
        commits: usize,
    },
    BranchExists(String),
    /// Empty, or longer than a label should be.
    BadBranchName,
    /// The log holds a record the store cannot apply, such as a commit to a
    /// branch that was never created. The log itself checked out.
    Inconsistent(String),
    /// The committer stopped before the commit was written.
    Stopped,
    /// The store follows another and takes no writes of its own.
    ReadOnly,
    /// The store writes for itself, so it takes in no other store's
    /// records.
    NotFollowing,
    /// Asked about the past, of a store that holds current values only
    /// ([`Store::open_current_values`]).
    NoHistory,
    /// The store answers a write only once a replica holds it, and no
    /// replica is keeping up. Nothing was written.
    NoReplica,
    /// The write is in this store's log, and no replica said it holds
    /// it within the time the store waits.
    NotReplicated,
    Keys(KeyError),
    /// The log has values sealed under this many keys the key file does
    /// not hold. Nothing was written.
    MissingKeys(usize),
    /// Records a replica was sent are sealed under this many keys its
    /// primary destroyed before the replica had them, and they cannot
    /// be taken in up to the erasure either. Nothing was written.
    KeysErased(usize),
    /// Opened with a key file, the log holds a value that is not sealed.
    NotSealed,
    /// Erasing needs encrypted values; the store was opened without keys.
    NoKeys,
    /// A table name is one part of a key: not empty, without a `/`.
    BadTableName,
    /// The table has been written to, on some branch, so how it is held
    /// can no longer be declared.
    TableInUse(Vec<u8>),
    /// The key's table keeps only its latest value, so it has none to give
    /// for a commit that is not the head of a branch.
    NoPast(Vec<u8>),
    /// A commit names a key of this table, which keeps no history and so
    /// takes no commits: its keys are written with a put.
    PlainTable(Vec<u8>),
    /// A put names this key, whose table keeps a history: its keys are
    /// written with a commit.
    NotPlain(Vec<u8>),
    /// The write was to be made only if `key` held what the writer
    /// expected ([`Expected`]), and it holds `held` instead: a value,
    /// or nothing, which is also what a value whose subject was erased
    /// reads as. Nothing was written.
    NotEqual {
        key: Vec<u8>,
        held: Option<Bytes>,
    },
    /// The branch has no change waiting at this head; the second field
    /// says why.
    NotWaiting(CommitId, NotWaiting),
    /// The writer named another write by the same `once` before. Nothing
    /// was written.
    OnceReused,
    /// A `once` must be 1 to [`MAX_ONCE_LEN`] visible ASCII characters;
    /// this says what is wrong with the one given.
    BadOnce(&'static str),
    /// A value of this key was sealed, before it was sent, under a key
    /// its subject's erasure destroyed meanwhile. Nothing was written;
    /// sent again, it is sealed under the subject's key as it is now.
    SealedBeforeErasure(Vec<u8>),
    /// A read made under a token could not be recorded, so it was not
    /// answered: the log takes no more records, or holds as many reads
    /// ahead of it as it may.
    ReadNotRecorded,
    /// A read made under a token, on a store that follows another: it
    /// writes nothing of its own, so it cannot record the read, and does
    /// not answer it.
    ReadOnReplica,
    /// A read whose record would be longer than
    /// [`MAX_READ_LEN`](reads::MAX_READ_LEN) bytes: refused unanswered.
    ReadTooLarge,
}

/// Why a branch has no change waiting at a head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotWaiting {
    /// The branch has been written to since that head.
    Moved,
    /// The change at that head was approved or rejected already.
    Decided,
    /// The branch never had a change at that head.
    None,
}

impl NotWaiting {
    /// One word for it, as tools match on.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Moved => "moved",
            Self::Decided => "decided",
            Self::None => "none",
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Log(error) => write!(f, "{error}"),
            Self::UnknownBranch(name) => write!(f, "no branch named {name:?}"),
            Self::UnknownCommit(id) => write!(f, "no commit {}", short(id)),
            Self::NotOnBranch(id) => write!(f, "commit {} is not on this branch", short(id)),
            Self::UnknownName(name) => write!(f, "no branch or commit named {name:?}"),
            Self::AmbiguousName(name) => write!(f, "more than one commit starts with {name:?}"),
            Self::TooFarBack {
                name,
                branch,
                commits,
            } if *commits == 0 => {
                write!(f, "{branch:?} has no commits yet, so {name:?} names none")
            }
            Self::TooFarBack {
                name,
                branch,
                commits,
            } => {
                let plural = if *commits == 1 { "" } else { "s" };
                write!(
                    f,
                    "{branch:?} has {commits} commit{plural}, so {name:?} goes back past its first"
                )
            }
            Self::BranchExists(name) => write!(f, "a branch named {name:?} already exists"),
            Self::BadBranchName => write!(f, "a branch name must be 1 to {MAX_BRANCH_NAME} bytes"),
            Self::Inconsistent(what) => write!(f, "the log cannot be applied: {what}"),
            Self::Stopped => write!(f, "the committer has stopped; nothing was written"),
            Self::ReadOnly => write!(
                f,
                "this store follows another and takes no writes of its own; nothing was written"
            ),
            Self::NoReplica => write!(
                f,
                "no replica holds what this server has written, and it answers a write only \
                 once one does; nothing was written"
            ),
            Self::NotReplicated => write!(
                f,
                "written on this server, but no replica said it holds it in time: it is here \
                 and will be sent on, and would be lost with this server until then"
            ),
            Self::NotFollowing => write!(
                f,
                "this store writes for itself and takes in no other store's records"
            ),
            Self::Keys(error) => write!(f, "{error}"),
            Self::MissingKeys(count) => write!(
                f,
                "the key file lacks {count} key(s) the log needs; nothing was written"
            ),
            Self::KeysErased(count) => write!(
                f,
                "the primary destroyed {count} key(s) before this replica had them, and the \
                 records it was sent cannot be taken in without them; nothing was written. \
                 If it stops here again when started again, make the replica again from a \
                 new backup"
            ),
            Self::NotSealed => write!(f, "the log holds values written without encryption"),
            Self::SealedBeforeErasure(key) => write!(
                f,
                "the subject of {:?} was erased while the write was on its way; nothing was \
                 written, and it can be sent again",
                String::from_utf8_lossy(key)
            ),
            Self::NoHistory => write!(
                f,
                "this store keeps current values only and nothing of the past"
            ),
            Self::NoKeys => write!(f, "values are not encrypted, so nothing can be erased"),
            Self::BadTableName => write!(f, "a table name must be one part of a key, without '/'"),
            Self::TableInUse(name) => write!(
                f,
                "table {:?} already has keys; its engine can only be declared before the first write",
                String::from_utf8_lossy(name)
            ),
            Self::PlainTable(name) => write!(
                f,
                "table {:?} keeps no history, so a commit cannot write it; write its keys on their own",
                String::from_utf8_lossy(name)
            ),
            Self::NotPlain(key) => write!(
                f,
                "{:?} is in a table that keeps its history; it is written with a commit",
                String::from_utf8_lossy(key)
            ),
            // The value is left out: errors are printed and logged.
            Self::NotEqual { key, .. } => write!(
                f,
                "{:?} does not hold what the write expected; nothing was written",
                String::from_utf8_lossy(key)
            ),
            Self::NoPast(name) => write!(
                f,
                "table {:?} keeps only the latest value; past commits hold none of it",
                String::from_utf8_lossy(name)
            ),
            Self::NotWaiting(head, why) => {
                let what = match why {
                    NotWaiting::Moved => "the branch has been written to since",
                    NotWaiting::Decided => "it was approved or rejected already",
                    NotWaiting::None => "the branch never had a change there",
                };
                write!(f, "no change waiting at {}: {what}", short(head))
            }
            Self::OnceReused => write!(f, "`once` was already used for a different write"),
            Self::BadOnce(why) => write!(f, "`once` {why}; nothing was written"),
            Self::ReadTooLarge => write!(
                f,
                "the read was not answered: its record would be more than {} bytes",
                reads::MAX_READ_LEN
            ),
            Self::ReadOnReplica => write!(
                f,
                "this server follows another and cannot record reads made under a token; \
                 read from the server it follows"
            ),
            Self::ReadNotRecorded => write!(
                f,
                "the read was not answered: its record could not be written to the log"
            ),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<KeyError> for StoreError {
    fn from(error: KeyError) -> Self {
        Self::Keys(error)
    }
}

impl From<LogError> for StoreError {
    fn from(error: LogError) -> Self {
        Self::Log(error)
    }
}

pub struct Store<S: Storage, C: Clock> {
    log: Log<S>,
    clock: C,
    branches: BTreeMap<String, Head>,
    commits: ByCommit<Arc<CommitInfo>>,
    /// The time of the latest commit, so times never go backwards.
    last_time: u64,
    /// Present when values are encrypted.
    sealer: Option<Sealer>,
    erasures: Vec<Erasure>,
    /// The fingerprint of every key an erasure in the log destroyed,
    /// with how many records the log held once it held the erasure.
    erased_keys: HashMap<Fingerprint, u64>,
    /// How many records the log held once its last erasure was written.
    erased_through: Option<u64>,
    tables: Tables,
    /// Per branch, the last change rejected on it.
    rejections: BTreeMap<String, Rejection>,
    /// Every approval and rejection, oldest first.
    decisions: Vec<Decision>,
    /// Per branch, what its waiting change is, kept as commits come in.
    waiting: waiting::Waiting,
    /// The values of tables that keep no history: one map, the same for
    /// every branch, shared with the views that read it.
    plain: Arc<plain::PlainMap>,
    /// Puts answered before they are on disk, until the log has them.
    unsynced: unsynced::Unsynced,
    /// Whether this store holds current values and nothing else: no
    /// tree, no record of commits. Only a replica does; see
    /// [`Store::open_current_values`].
    current_only: bool,
    /// How many cells may wait beside a branch's tree once a record is
    /// applied; see `head`. None, unless whoever holds the store says
    /// otherwise.
    cells_wait: usize,
    /// Each writer's `once`s and the commits they name, found again in
    /// the log when it is opened.
    onces: once::Onces,
    /// Reads answered under a token whose records the log does not hold
    /// yet, and the ones it holds.
    pending_reads: crate::log::ReadBatch,
    kept_reads: kept::KeptReads,
}

impl<S: Storage, C: Clock> Store<S, C> {
    /// Opens the log and replays every record. Values are kept as given.
    pub fn open(storage: S, clock: C) -> Result<Self, StoreError> {
        Self::open_with(storage, clock, None)
    }

    /// Opens the log with its key file, and encrypts every value from here
    /// on. Refuses a log whose values are not all sealed under keys the key
    /// file holds, before anything is written.
    pub fn open_sealed(
        storage: S,
        keys: Keys<Box<dyn KeyStorage + Send>>,
        clock: C,
    ) -> Result<Self, StoreError> {
        Self::open_with(storage, clock, Some(Sealer::new(keys)))
    }

    /// Opens the log to hold current values only, as a replica may that
    /// answers reads and nothing about the past: every value on every
    /// branch as it is now, with no tree and no record of commits, so
    /// what the store holds in memory does not grow with every write.
    /// With `keys`, as [`Self::open_sealed`].
    ///
    /// Such a store takes in its primary's records and writes none of
    /// its own: merges, conflicts and approvals need the tree. Its log
    /// is whole all the same, and opened in any other way the same file
    /// holds the history. Ask [`Self::keeps_history`] before asking it
    /// about the past: it holds none, which is not the same as nothing
    /// having happened.
    pub fn open_current_values(
        storage: S,
        keys: Option<Keys<Box<dyn KeyStorage + Send>>>,
        clock: C,
    ) -> Result<Self, StoreError> {
        let sealer = keys.map(Sealer::new);
        Self::replay_as(storage, clock, sealer, false, true, CELLS_WAIT_TO_OPEN)
            .map(|(store, _)| store)
    }

    /// Whether this store can answer about the past. One opened with
    /// [`Self::open_current_values`] cannot.
    pub fn keeps_history(&self) -> bool {
        !self.current_only
    }

    /// Refuses a question about the past if this store keeps none. For
    /// the reads that can refuse; those that return a list cannot, and
    /// return an empty one, which is why [`Self::keeps_history`] is to be
    /// asked first.
    pub(crate) fn check_keeps_history(&self) -> Result<(), StoreError> {
        if self.current_only {
            return Err(StoreError::NoHistory);
        }
        Ok(())
    }

    /// Refuses a write of this store's own if it holds current values
    /// only.
    fn check_writes_for_itself(&self) -> Result<(), StoreError> {
        if self.current_only {
            return Err(StoreError::ReadOnly);
        }
        Ok(())
    }

    fn open_with(storage: S, clock: C, sealer: Option<Sealer>) -> Result<Self, StoreError> {
        Self::replay(storage, clock, sealer, false).map(|(store, _)| store)
    }

    /// Opens the log and replays every record. With `keep`, also returns
    /// each record with the ids of the commits it held.
    fn replay(
        storage: S,
        clock: C,
        sealer: Option<Sealer>,
        keep: bool,
    ) -> Result<(Self, Vec<Replayed>), StoreError> {
        Self::replay_as(storage, clock, sealer, keep, false, CELLS_WAIT_TO_OPEN)
    }

    /// As [`Self::replay`], holding current values only if asked, with
    /// up to `cells_wait` cells beside each tree until the last record.
    fn replay_as(
        storage: S,
        clock: C,
        sealer: Option<Sealer>,
        keep: bool,
        current_only: bool,
        cells_wait: usize,
    ) -> Result<(Self, Vec<Replayed>), StoreError> {
        // A record at a time: all of a log's records decoded at once
        // take several times the log's bytes, for as long as it is read.
        let (log, records) = Log::open_lazily(storage)?;
        let kept_reads = kept::KeptReads::new(log.reader());
        let ring = sealer.as_ref().map(Sealer::ring);
        // What the log's values are sealed under and the key file lacks,
        // and what its erasures destroyed, gathered as the records go by.
        let mut lacked: HashSet<Fingerprint> = HashSet::new();
        let mut erased: Vec<Fingerprint> = Vec::new();
        let mut store = Self {
            log,
            clock,
            branches: BTreeMap::from([(MAIN_BRANCH.to_owned(), Head::empty())]),
            commits: ByCommit::default(),
            last_time: 0,
            sealer,
            erasures: Vec::new(),
            erased_keys: HashMap::new(),
            erased_through: None,
            tables: Tables::default(),
            rejections: BTreeMap::new(),
            waiting: waiting::Waiting::default(),
            decisions: Vec::new(),
            plain: Arc::new(plain::PlainMap::new()),
            unsynced: unsynced::Unsynced::default(),
            current_only,
            cells_wait,
            onces: once::Onces::default(),
            pending_reads: crate::log::ReadBatch::default(),
            kept_reads,
        };
        let mut replayed = Vec::new();
        for record in records {
            let (number, record) = record?;
            if let Record::Erase(erase) = &record {
                store.note_erased(erase.key_fingerprint, number + 1);
                erased.push(erase.key_fingerprint);
            }
            if let Some(ring) = &ring {
                lacked.extend(keys_lacked(std::slice::from_ref(&record), ring)?.into_keys());
            }
            store.keep_reads_of(&record, number);
            let ids = store
                .apply(&record)
                .map_err(|e| StoreError::Inconsistent(e.to_string()))?;
            if keep {
                replayed.push((record, ids));
            }
        }
        store.let_cells_wait(0);
        // Every value in the log must be sealed under a key the key file
        // holds, or one an erasure in the log destroyed. Neither file
        // was written while the records were applied, so a store that
        // does not check out is dropped as it was found.
        let missing = lacked
            .iter()
            .filter(|lacked| !erased.contains(lacked))
            .count();
        if missing > 0 {
            return Err(StoreError::MissingKeys(missing));
        }
        // Every record decoded and every key is there: now the file may
        // be written, to cut a torn tail and make what was read durable.
        store.log.settle()?;
        // An erasure is logged before its key is destroyed; finish any a
        // crash cut short. Only now, after the log checked out against the
        // key file, is the key file written.
        if let Some(sealer) = &mut store.sealer {
            for fingerprint in &erased {
                sealer.erase_fingerprint(fingerprint)?;
            }
        }
        Ok((store, replayed))
    }

    /// Writes `edits` to `branch` as one commit and returns its id once it
    /// is durable. If the log fails, nothing changes and, as with the log,
    /// the store refuses further writes.
    pub fn commit(
        &mut self,
        branch: &str,
        edits: Vec<Edit>,
        provenance: Provenance,
    ) -> Result<CommitId, StoreError> {
        // Before a key is made for a subject this store would be the
        // first to write.
        self.check_writes_for_itself()?;
        let edits = self.seal(edits)?;
        self.commit_with(branch, edits, provenance, None)
    }

    /// Writes several commits with one sync and returns once all of them
    /// are durable: a crash keeps all or none. They apply in order, each a
    /// commit of its own, so two to one branch follow each other. A request
    /// to an unknown branch is refused on its own; the result for each
    /// request is in its place. If the log fails, none is written.
    pub fn commit_all(
        &mut self,
        requests: Vec<CommitRequest>,
    ) -> Result<Vec<Result<CommitId, StoreError>>, StoreError> {
        self.write_requests(requests.into_iter().map(Request::Commit).collect(), false)
    }

    /// Writes commits and puts with one sync, as one record, and returns
    /// once all of them are durable: a crash keeps all or none. A request
    /// that cannot be written is refused on its own; the result for each
    /// request is in its place, a put's being an id that names nothing.
    /// If the log fails, none is written.
    ///
    /// With `may_answer_early`, requests that are all puts to plain-async
    /// tables are answered once applied, and written with the next
    /// record: see [`Store::sync_puts`].
    pub(crate) fn write_requests(
        &mut self,
        requests: Vec<Request>,
        may_answer_early: bool,
    ) -> Result<Vec<Result<CommitId, StoreError>>, StoreError> {
        self.check_writes_for_itself()?;
        let time = self.next_time();
        // Puts that are answered before they are on disk need their keys
        // no sooner than they are written: the keys are held with them.
        // Anything else in the group, and its keys are durable first.
        let holds_keys = may_answer_early
            && requests.iter().all(|request| match request {
                Request::Commit(_) | Request::SealedCommit(_) | Request::If(..) => false,
                Request::Put(edits) | Request::SealedPut(edits) => self.may_answer_early(edits),
            });
        if let Some(sealer) = &mut self.sealer {
            let written = requests
                .iter()
                .filter(|request| {
                    !matches!(request, Request::SealedPut(_) | Request::SealedCommit(_))
                })
                .flat_map(Request::edits)
                .filter(|edit| edit.value.is_some())
                .map(|edit| edit.key.as_slice());
            if holds_keys {
                sealer.hold_keys_for(written)?;
            } else {
                sealer.make_keys_for(written)?;
            }
        }
        let has_conditions = requests
            .iter()
            .any(|request| matches!(request, Request::If(..)));
        let mut group = group::Group::new(may_answer_early, has_conditions);
        let mut outcomes = Vec::with_capacity(requests.len());
        for request in requests {
            outcomes.push(self.take(request, time, &mut group)?);
        }
        let mut puts = group.puts;
        if group.is_early {
            // What does not fit under the bound is written like any other.
            puts = self.hold(puts)?.unwrap_or_default();
        }
        let ids = self.write_both(group.commits, puts)?;
        let mut next = ids.iter();
        Ok(outcomes
            .into_iter()
            .map(|outcome| match outcome {
                Outcome::Refused(error) => Err(error),
                Outcome::Commit => Ok(*next.next().expect("one id per accepted commit")),
                Outcome::Put => Ok(NO_COMMIT),
                Outcome::Already(id) => Ok(id),
                Outcome::Repeat(at) => Ok(ids[at]),
            })
            .collect())
    }

    fn commit_with(
        &mut self,
        branch: &str,
        edits: Vec<Edit>,
        provenance: Provenance,
        merged: Option<CommitId>,
    ) -> Result<CommitId, StoreError> {
        self.require_branch(branch)?;
        self.refuse_plain(&edits)?;
        let request = CommitRequest {
            branch: branch.to_owned(),
            edits,
            provenance,
            once: None,
        };
        let commit = new_commit(request, self.next_time(), merged);
        let ids = self.write(vec![commit])?;
        Ok(ids[0])
    }

    /// A commit cannot write a table that keeps no history.
    fn refuse_plain(&self, edits: &[Edit]) -> Result<(), StoreError> {
        match edits
            .iter()
            .find_map(|edit| self.tables.plain_table_of(&edit.key))
        {
            Some(table) => Err(StoreError::PlainTable(table.to_vec())),
            None => Ok(()),
        }
    }

    /// Writes `edits` to tables that keep no history, in order, and
    /// returns once they are durable. Each key then holds its new value
    /// on every branch; nothing records who wrote it or what it held
    /// before. Refused, with nothing written, if any key is in a table
    /// that keeps its history. No edits write nothing.
    pub fn put(&mut self, edits: Vec<Edit>) -> Result<(), StoreError> {
        let mut answers = self.write_requests(vec![Request::Put(edits)], false)?;
        answers.pop().expect("one answer per request").map(drop)
    }

    /// A put cannot write a table that keeps its history.
    fn refuse_not_plain(&self, edits: &[Edit]) -> Result<(), StoreError> {
        match edits
            .iter()
            .find(|edit| self.tables.plain_table_of(&edit.key).is_none())
        {
            Some(edit) => Err(StoreError::NotPlain(edit.key.clone())),
            None => Ok(()),
        }
    }

    /// Seals the values of edits coming in, if values are encrypted.
    /// Merges and undo copy values already sealed and do not come here.
    fn seal(&mut self, edits: Vec<Edit>) -> Result<Vec<Edit>, StoreError> {
        let Some(sealer) = &mut self.sealer else {
            return Ok(edits);
        };
        edits
            .into_iter()
            .map(|edit| {
                let value = match edit.value {
                    Some(value) => Some(sealer.seal(&edit.key, &value)?),
                    None => None,
                };
                Ok(Edit {
                    key: edit.key,
                    value,
                })
            })
            .collect()
    }

    /// Opens a value going out, if values are encrypted.
    fn reveal(&self, key: &[u8], value: Option<Bytes>) -> Option<Bytes> {
        reveal(self.sealer.as_ref().map(Sealer::ring).as_ref(), key, value)
    }

    /// Destroys the subject's key, so none of its values, current or past,
    /// on any branch, can be read again. The history keeps its shape: the
    /// commits, who made them and why, and which keys they changed. The
    /// erasure is logged first, with who did it and why, so a crash before
    /// the key is destroyed is finished when the store next opens. Returns
    /// whether the subject had a key.
    pub fn erase(&mut self, subject: &[u8], provenance: Provenance) -> Result<bool, StoreError> {
        self.check_writes_for_itself()?;
        let time = self.next_time();
        let sealer = self.sealer.as_mut().ok_or(StoreError::NoKeys)?;
        let Some(key_fingerprint) = sealer.fingerprint_of(subject) else {
            return Ok(false);
        };
        let record = Record::Erase(Erase {
            subject: subject.to_vec(),
            key_fingerprint,
            who: provenance.who,
            why: provenance.why,
            approved_by: provenance.approved_by,
            time,
        });
        self.append(&record)?;
        self.apply(&record)?;
        self.note_erased(key_fingerprint, self.log.records());
        let sealer = self.sealer.as_mut().ok_or(StoreError::NoKeys)?;
        sealer.erase(subject, &key_fingerprint)?;
        Ok(true)
    }

    /// Declares that `table`, the first part of its keys, is held by
    /// `engine`. Logged with who did it and why. Refused once anything has
    /// been written to the table, on any branch, and for a name that is not
    /// one part of a key; nothing is written then.
    pub fn declare_table(
        &mut self,
        table: &[u8],
        engine: Engine,
        provenance: Provenance,
    ) -> Result<(), StoreError> {
        self.tables
            .check(table)
            .map_err(|refusal| refused(refusal, table))?;
        let time = self.next_time();
        let record = Record::Table(Table {
            name: table.to_vec(),
            engine,
            who: provenance.who,
            why: provenance.why,
            approved_by: provenance.approved_by,
            time,
        });
        self.append(&record)?;
        self.apply(&record).map(drop)
    }

    /// Every declared table and its engine. A table not here keeps its
    /// history.
    pub fn tables(&self) -> &BTreeMap<Vec<u8>, Engine> {
        self.tables.declared()
    }

    /// The engine that holds `key`'s table.
    pub fn engine_of(&self, key: &[u8]) -> Engine {
        self.tables.engine_of(key)
    }

    /// Every subject erased, oldest first.
    /// How many records the log held once its last erasure was written,
    /// or `None` if nothing was erased: a copy of the log that holds at
    /// least as many holds the record of every erasure.
    pub fn erased_through(&self) -> Option<u64> {
        self.erased_through
    }

    /// Notes that the record of the erasure of `key` is the `at`th of
    /// the log. Records are applied in order, so the last noted is the
    /// last erasure.
    fn note_erased(&mut self, key: Fingerprint, at: u64) {
        self.erased_keys.insert(key, at);
        self.erased_through = Some(at);
    }

    pub fn erasures(&self) -> &[Erasure] {
        &self.erasures
    }

    /// Never earlier than a time already recorded.
    fn next_time(&mut self) -> u64 {
        self.clock.now_micros().max(self.last_time)
    }

    /// Appends the commits as one record, then applies them in order.
    fn write(&mut self, commits: Vec<Commit>) -> Result<Vec<CommitId>, StoreError> {
        self.write_both(commits, Vec::new())
    }

    /// Appends the commits and the puts as one record, then applies them:
    /// the commits in order, then the puts in order. Nothing to write is
    /// no record. Puts answered earlier and not yet in the log go first
    /// in the same record when it has room, in one of their own before it
    /// otherwise.
    fn write_both(
        &mut self,
        mut commits: Vec<Commit>,
        mut puts: Vec<Edit>,
    ) -> Result<Vec<CommitId>, StoreError> {
        if commits.is_empty() && puts.is_empty() {
            return Ok(Vec::new());
        }
        self.check_writes_for_itself()?;
        self.write_held_keys()?;
        let len: usize =
            BATCH_OVERHEAD + edits_len(&puts) + commits.iter().map(written_len).sum::<usize>();
        if self.unsynced.len + len > MAX_PAYLOAD_LEN {
            self.sync_puts()?;
        }
        // What the record comes to with them.
        let len = len + self.unsynced.len;
        // Already applied when they were answered.
        let held = self.take_held();
        let applied_before = held.len();
        if applied_before > 0 {
            puts.splice(0..0, held);
        }
        let record = match (commits.len(), puts.is_empty()) {
            (1, true) => Record::Commit(commits.pop().expect("one commit")),
            (_, true) => Record::Group(commits),
            (0, false) => Record::Puts(puts),
            (_, false) => Record::Batch { commits, puts },
        };
        // The reads answered before it go in its frame.
        let carried = match self.with_pending_reads(record, len) {
            Ok(record) => match self.log.append(&record) {
                Ok(()) => Ok(record),
                Err(error) => Err((error.into(), Some(record_for_reads(&record)))),
            },
            Err(error) => Err((error, None)),
        };
        let record = match carried {
            Ok(record) => record,
            Err((error, reads)) => {
                // The puts it carried were answered, and are now nowhere
                // but in memory; its reads are held again.
                self.unsynced.is_lost |= applied_before > 0;
                if let Some(reads) = reads {
                    self.put_back_reads(reads);
                }
                return Err(error);
            }
        };
        self.keep_reads_written(&record);
        let record = record.without_reads().expect("a write is not reads alone");
        match record {
            Record::Puts(puts) => {
                self.apply_puts(&puts[applied_before..]);
                Ok(Vec::new())
            }
            Record::Batch { commits, puts } => {
                let ids = self.apply(&Record::Group(commits.clone()));
                self.apply_puts(&puts[applied_before..]);
                ids
            }
            _ => self.apply(record),
        }
    }

    /// Appends a record of any other kind, after the puts answered
    /// before it, so the log keeps the order things were answered in.
    fn append(&mut self, record: &Record) -> Result<(), StoreError> {
        self.check_writes_for_itself()?;
        self.sync_puts()?;
        self.write_held_keys()?;
        Ok(self.log.append(record)?)
    }

    /// Makes durable the keys that were put in use with the puts they
    /// sealed and held like them. Before every record: a value is never
    /// on disk under a key that is not. If the key file refuses them
    /// while puts are held, they are counted lost, which stops a
    /// server: the next write would try the key file again, but a
    /// server whose key file fails is not left answering puts it may
    /// never be able to keep.
    pub(crate) fn write_held_keys(&mut self) -> Result<(), StoreError> {
        let Some(sealer) = self.sealer.as_mut().filter(|sealer| sealer.has_held_keys()) else {
            return Ok(());
        };
        if let Err(error) = sealer.write_held_keys() {
            self.unsynced.is_lost |= !self.unsynced.edits.is_empty();
            return Err(error.into());
        }
        Ok(())
    }

    /// Makes a branch that starts where `from` is now.
    pub fn create_branch(&mut self, name: &str, from: &str) -> Result<(), StoreError> {
        if name.is_empty() || name.len() > MAX_BRANCH_NAME {
            return Err(StoreError::BadBranchName);
        }
        if self.branches.contains_key(name) {
            return Err(StoreError::BranchExists(name.to_owned()));
        }
        self.require_branch(from)?;
        let record = Record::Branch(Branch {
            name: name.to_owned(),
            from: from.to_owned(),
        });
        self.append(&record)?;
        self.apply(&record).map(drop)
    }

    /// The live value of `key` on `branch`.
    pub fn get(&self, branch: &str, key: &[u8]) -> Option<Bytes> {
        if self.tables.plain_table_of(key).is_some() {
            self.branches.get(branch)?;
            return self.reveal(key, self.plain.get(key));
        }
        self.cell(branch, key)?.value
    }

    /// What `key` holds on `branch` now, and whether that is a value
    /// whose subject was erased. Answers for every kind of table.
    pub fn current(&self, branch: &str, key: &[u8]) -> (Option<Bytes>, bool) {
        if self.tables.plain_table_of(key).is_none() {
            return self
                .cell(branch, key)
                .map_or((None, false), |cell| (cell.value, cell.erased));
        }
        if !self.branches.contains_key(branch) {
            return (None, false);
        }
        let held = self.plain.get(key);
        let was_written = held.is_some();
        let value = self.reveal(key, held);
        let erased = was_written && value.is_none();
        (value, erased)
    }

    /// Every branch as it is now, to read from other threads.
    pub fn view(&self) -> View {
        View::new(
            self.branches
                .iter()
                .map(|(name, head)| {
                    let (tree, beside) = head.parts();
                    (name.clone(), (tree, head.latest.clone(), beside))
                })
                .collect(),
            self.sealer.as_ref().map(Sealer::ring),
            Arc::clone(&self.plain),
            self.tables.plain(),
        )
    }

    /// The value of `key` as `commit` left it. A latest-value table keeps
    /// no past, so for its keys only the head of a branch can answer; any
    /// other commit is refused rather than read as holding nothing.
    pub fn get_at(&self, commit: &CommitId, key: &[u8]) -> Result<Option<Bytes>, StoreError> {
        self.check_keeps_history()?;
        if !self.commits.contains_key(commit) {
            return Err(StoreError::UnknownCommit(*commit));
        }
        if let Some(table) = self.table_without_history_of(key)
            && self.head_of(commit).is_none()
        {
            return Err(StoreError::NoPast(table.to_vec()));
        }
        if self.tables.plain_table_of(key).is_some() {
            return Ok(self.reveal(key, self.plain.get(key)));
        }
        let Some(cell) = self.cell_at(commit, key) else {
            return Ok(None);
        };
        Ok(self.reveal(key, decode_cell(&cell).value))
    }

    /// The cell of `key` on `branch`: its value, or the removal, and the
    /// commit that made it. `None` if the key was never written there.
    pub fn cell(&self, branch: &str, key: &[u8]) -> Option<Cell> {
        self.raw_cell(branch, key)
            .map(|cell| self.revealed(key, cell))
    }

    fn raw_cell(&self, branch: &str, key: &[u8]) -> Option<Cell> {
        let head = self.branches.get(branch)?;
        let bytes = if self.is_latest(key) {
            head.latest.get(key).map(|cell| &**cell)
        } else {
            head.held(key)
        };
        bytes.map(decode_cell)
    }

    fn revealed(&self, key: &[u8], cell: Cell) -> Cell {
        let was_written = cell.value.is_some();
        let value = self.reveal(key, cell.value);
        Cell {
            erased: was_written && value.is_none(),
            value,
            changed_by: cell.changed_by,
        }
    }

    /// Every change to `key` that `branch` can see, newest first.
    pub fn history(&self, branch: &str, key: &[u8]) -> Vec<Cell> {
        self.history_up_to(branch, key, usize::MAX)
    }

    /// Every live key and value on `branch`, in key order.
    pub fn entries(&self, branch: &str) -> Vec<(Bytes, Bytes)> {
        let Some(head) = self.branches.get(branch) else {
            return Vec::new();
        };
        self.head_entries(head)
    }

    /// Every live key and value as `commit` left it, in key order. A
    /// latest-value table keeps no past, so its keys are there only when
    /// `commit` is the head of a branch.
    pub fn entries_at(&self, commit: &CommitId) -> Vec<(Bytes, Bytes)> {
        if let Some(head) = self.head_of(commit) {
            return self.head_entries(head);
        }
        self.tree_at(commit)
            .map(|tree| self.live_entries(&tree))
            .unwrap_or_default()
    }

    /// The branch head that is `commit`, if any.
    fn head_of(&self, commit: &CommitId) -> Option<&Head> {
        self.branches
            .values()
            .find(|head| head.commit == Some(*commit))
    }

    fn head_entries(&self, head: &Head) -> Vec<(Bytes, Bytes)> {
        let mut entries = self.live_entries(&head.tree());
        if head.latest.is_empty() && self.plain.is_empty() {
            return entries;
        }
        entries.extend(
            self.plain
                .sorted_entries()
                .into_iter()
                .filter_map(|(key, sealed)| {
                    let value = self.reveal(&key, Some(sealed))?;
                    Some((key, value))
                }),
        );
        entries.extend(
            head.latest
                .sorted_entries()
                .into_iter()
                .filter_map(|(key, bytes)| {
                    let value = self.reveal(&key, decode_cell(&bytes).value)?;
                    Some((key, value))
                }),
        );
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    /// The cell of `key` as `commit` left it, found from the head of its
    /// branch at the cost of the times the key was written since. A
    /// latest-value table keeps no past: its keys have a cell only at the
    /// head of a branch.
    fn cell_at(&self, commit: &CommitId, key: &[u8]) -> Option<Bytes> {
        if self.is_latest(key) {
            return self.head_of(commit)?.latest.get(key).cloned();
        }
        let at = self.commits.get(commit)?;
        // A branch's head only ever moves on from its own commits, so
        // `commit` is on the line of its branch's head.
        let head = self.branches.get(&at.branch)?;
        debug_assert!(self.line_head(at).is_some(), "a commit left its branch");
        // The key's own chain: each cell names the commit that wrote it,
        // and that commit holds the cell it replaced. The first one
        // written at or before `commit` is the one that stood then.
        let mut cell = head.held(key).map(Bytes::from);
        while let Some(current) = &cell {
            let writer = self.commits.get(&writer_of(current))?;
            if writer.depth <= at.depth {
                break;
            }
            cell = self.replaced(writer, writer.written(key)?);
        }
        cell
    }

    /// The head of the branch `commit` was written to, checked to have
    /// `commit` on its line: a branch's head only moves on from its own
    /// commits, so it always has.
    fn line_head(&self, commit: &CommitInfo) -> Option<&Head> {
        let head = self.branches.get(&commit.branch)?;
        let tip = self.commits.get(&head.commit?)?;
        let mut back = tip.depth.checked_sub(commit.depth)?;
        let mut info = tip;
        while back > 0 {
            info = self.commits.get(&info.parent?)?;
            back -= 1;
        }
        (info.id == commit.id).then_some(head)
    }

    /// The whole tree as `commit` left it: a branch's head as it is, any
    /// other made from whichever end of its line is nearer, the head or
    /// the start.
    fn tree_at(&self, commit: &CommitId) -> Option<Tree> {
        if let Some(head) = self.head_of(commit) {
            return Some(head.tree().into_owned());
        }
        let at = self.commits.get(commit)?;
        let head = self.line_head(at)?;
        let tip = self.commits.get(&head.commit?)?;
        if tip.depth - at.depth <= at.depth {
            Some(self.tree_undone(at, head))
        } else {
            self.tree_replayed(at)
        }
    }

    /// The tree as `commit` left it, from nothing: every key written up
    /// to it, with its last cell. Walking back from the newest, the first
    /// cell seen for a key is the one that stands.
    fn tree_replayed(&self, commit: &CommitInfo) -> Option<Tree> {
        let mut latest: BTreeMap<Bytes, Bytes> = BTreeMap::new();
        let mut next = Some(commit);
        while let Some(info) = next {
            for written in info.history_cells() {
                latest
                    .entry(written.key.clone())
                    .or_insert_with(|| written.cell.clone());
            }
            next = match info.parent {
                Some(parent) => Some(self.commits.get(&parent)?.as_ref()),
                None => None,
            };
        }
        Some(Tree::from_sorted(latest.into_iter().collect()))
    }

    /// The tree as `commit` left it, from the head of its branch: every
    /// key written since is put back to the cell its first write since
    /// replaced, or taken out if it replaced none.
    fn tree_undone(&self, at: &CommitInfo, head: &Head) -> Tree {
        let mut before: BTreeMap<Bytes, Option<Bytes>> = BTreeMap::new();
        let mut next = head.commit;
        while let Some(info) = next.and_then(|id| self.commits.get(&id)) {
            if info.id == at.id {
                break;
            }
            for written in info.history_cells() {
                before.insert(written.key.clone(), self.replaced(info, written));
            }
            next = info.parent;
        }
        let state = head.tree();
        if before.len() >= state.len() / REBUILD_SHARE {
            return rebuilt(&state, before);
        }
        let mut tree = state.into_owned();
        let mut put_back = Vec::with_capacity(before.len());
        for (key, cell) in before {
            match cell {
                Some(cell) => put_back.push((key, cell)),
                None => tree = tree.remove(&key),
            }
        }
        tree.insert_sorted(put_back)
    }

    /// The latest commit on `branch`, or `None` if it has none or does not
    /// exist.
    pub fn head(&self, branch: &str) -> Option<CommitId> {
        self.branches.get(branch)?.commit
    }

    pub fn branches(&self) -> impl Iterator<Item = &str> {
        self.branches.keys().map(String::as_str)
    }

    /// The commits of `branch`, newest first, following first parents: the
    /// branch's own line, with each merge as one commit.
    pub fn log(&self, branch: &str) -> Vec<&CommitInfo> {
        self.log_up_to(branch, usize::MAX)
    }

    /// Finds a commit by name: a branch (its latest commit), a branch and
    /// `~n` for the commit `n` steps back on its own line, or the start of a
    /// commit id in hex, at least `MIN_ID_PREFIX` characters and matching
    /// one commit only.
    pub fn resolve(&self, name: &str) -> Result<CommitId, StoreError> {
        self.check_keeps_history()?;
        let (branch, back) = match name.rsplit_once('~') {
            Some((branch, n)) => match n.parse::<usize>() {
                Ok(n) => (branch, n),
                Err(_) => return Err(StoreError::UnknownName(name.to_owned())),
            },
            None => (name, 0),
        };
        if self.branches.contains_key(branch) {
            // Only as far back as named: a branch's line can hold
            // millions of commits, and the question holds the writers.
            let line = self.log_up_to(branch, back.saturating_add(1));
            return match line.get(back) {
                Some(info) => Ok(info.id),
                None => Err(StoreError::TooFarBack {
                    name: name.to_owned(),
                    branch: branch.to_owned(),
                    commits: self.log(branch).len(),
                }),
            };
        }
        let prefix = name.to_ascii_lowercase();
        let is_hex = prefix.len() >= MIN_ID_PREFIX && prefix.bytes().all(|b| b.is_ascii_hexdigit());
        if !is_hex {
            return Err(StoreError::UnknownName(name.to_owned()));
        }
        // Compared a digit at a time, not spelled out: every commit is
        // looked at, and spelling each id took seconds for millions.
        let mut found = self
            .commits
            .keys()
            .filter(|id| starts_with_hex(id, prefix.as_bytes()));
        match (found.next(), found.next()) {
            (Some(id), None) => Ok(*id),
            (Some(_), Some(_)) => Err(StoreError::AmbiguousName(name.to_owned())),
            (None, _) => Err(StoreError::UnknownName(name.to_owned())),
        }
    }

    pub fn commit_info(&self, id: &CommitId) -> Option<&CommitInfo> {
        self.commits.get(id).map(Arc::as_ref)
    }

    /// The time recorded on the latest commit.
    pub fn last_time(&self) -> u64 {
        self.last_time
    }

    /// How many cells commits keep for diffs, history and merges. Tests use
    /// this to check that a latest-value table on `main` keeps none.
    #[doc(hidden)]
    pub fn cells_kept(&self) -> usize {
        self.commits.values().map(|info| info.cells.len()).sum()
    }

    fn require_branch(&self, name: &str) -> Result<(), StoreError> {
        if self.branches.contains_key(name) {
            Ok(())
        } else {
            Err(StoreError::UnknownBranch(name.to_owned()))
        }
    }

    /// Applies a record and returns the ids of the commits it held.
    fn apply(&mut self, record: &Record) -> Result<Vec<CommitId>, StoreError> {
        match record {
            Record::Branch(branch) => {
                // The new branch starts with a tree that holds every
                // cell: cells waiting on both would be noted twice.
                let from = self
                    .branches
                    .get_mut(&branch.from)
                    .ok_or_else(|| StoreError::UnknownBranch(branch.from.clone()))?;
                from.settle();
                let from = from.clone();
                if self.branches.insert(branch.name.clone(), from).is_some() {
                    return Err(StoreError::BranchExists(branch.name.clone()));
                }
                self.waiting.branched(&branch.name, &branch.from);
                Ok(Vec::new())
            }
            Record::Commit(commit) => {
                let id = self.apply_commit(commit)?;
                self.settle_past_what_may_wait(&commit.branch);
                Ok(vec![id])
            }
            Record::Erase(erase) => {
                self.erasures.push(Erasure {
                    subject: erase.subject.clone(),
                    provenance: Provenance {
                        who: erase.who.clone(),
                        why: erase.why.clone(),
                        approved_by: erase.approved_by.clone(),
                    },
                    time: erase.time,
                });
                self.last_time = self.last_time.max(erase.time);
                Ok(Vec::new())
            }
            Record::Group(commits) => {
                let ids = commits
                    .iter()
                    .map(|commit| self.apply_commit(commit))
                    .collect();
                for commit in commits {
                    self.settle_past_what_may_wait(&commit.branch);
                }
                ids
            }
            Record::Puts(puts) => {
                self.apply_puts(puts);
                Ok(Vec::new())
            }
            Record::Batch { commits, puts } => {
                let ids = self.apply(&Record::Group(commits.clone()));
                self.apply_puts(puts);
                ids
            }
            // Kept by whoever applies the record, who knows its number.
            Record::Reads(_) => Ok(Vec::new()),
            Record::WithReads {
                record: written, ..
            } => self.apply(written),
            Record::Table(table) => {
                self.tables
                    .declare(&table.name, table.engine)
                    .map_err(|refusal| refused(refusal, &table.name))?;
                self.last_time = self.last_time.max(table.time);
                Ok(Vec::new())
            }
            Record::Reject(reject) => {
                self.require_branch(&reject.branch)?;
                if self.current_only {
                    self.last_time = self.last_time.max(reject.time);
                    return Ok(Vec::new());
                }
                self.decisions.push(Decision {
                    decided: Decided::Rejected,
                    branch: reject.branch.clone(),
                    head: reject.head,
                    provenance: Provenance {
                        who: reject.who.clone(),
                        why: reject.why.clone(),
                        approved_by: None,
                    },
                    time: reject.time,
                });
                self.rejections.insert(
                    reject.branch.clone(),
                    Rejection {
                        head: reject.head,
                        provenance: Provenance {
                            who: reject.who.clone(),
                            why: reject.why.clone(),
                            approved_by: None,
                        },
                        time: reject.time,
                    },
                );
                self.last_time = self.last_time.max(reject.time);
                Ok(Vec::new())
            }
        }
    }

    /// Applies one commit. Its cells wait beside the tree of its branch
    /// for the caller to put in.
    fn apply_commit(&mut self, commit: &Commit) -> Result<CommitId, StoreError> {
        let tables = &self.tables;
        let head = self
            .branches
            .get_mut(&commit.branch)
            .ok_or_else(|| StoreError::UnknownBranch(commit.branch.clone()))?;
        let id = commit_id(head.commit, commit);
        // Holding current values only, every key is held as a table
        // that keeps its latest value holds it.
        let current_only = self.current_only;
        let is_latest = |key: &[u8]| current_only || tables.engine_of(key) == Engine::Latest;
        let all_cells = cells_of(head, commit, &id, &is_latest);
        let touched: Vec<Bytes> = all_cells.iter().map(|(key, _)| key.clone()).collect();
        let (latest_cells, cells): (Vec<_>, Vec<_>) =
            all_cells.into_iter().partition(|(key, _)| is_latest(key));
        let written = written_over(&cells, |key| head.before(key));
        let latest_written = if commit.branch == MAIN_BRANCH || current_only {
            Vec::new()
        } else {
            written_over(&latest_cells, |key| {
                let replaced = head.latest.get(key).cloned();
                Some(replaced.map_or(Before::Nothing, Before::Cell))
            })
        };
        let mut latest = head.latest.clone();
        for (key, cell) in latest_cells {
            if decode_cell(&cell).value.is_some() {
                latest.put(key, cell);
            } else {
                latest = latest.remove(&key);
            }
        }
        // What follows is the record of the commit, which a store that
        // holds current values only does not keep, or make.
        if current_only {
            head.wait(cells, None);
            head.commit = Some(id);
            head.latest = latest;
            for key in &touched {
                self.tables.note_written(key);
            }
            self.last_time = self.last_time.max(commit.time);
            return Ok(id);
        }
        let depth = head
            .commit
            .and_then(|parent| self.commits.get(&parent))
            .map_or(0, |parent| parent.depth + 1);
        let info = CommitInfo {
            id,
            depth,
            parent: head.commit,
            merged: commit.merged,
            branch: commit.branch.clone(),
            provenance: Provenance {
                who: commit.who.clone(),
                why: commit.why.clone(),
                approved_by: commit.approved_by.clone(),
            },
            time: commit.time,
            latest_from: u32::try_from(written.len())
                .expect("a record holds fewer cells than a u32 counts"),
            cells: written.into_iter().chain(latest_written).collect(),
        };
        let info = Arc::new(info);
        head.wait(cells, Some(&info));
        head.commit = Some(id);
        head.latest = latest;
        for key in &touched {
            self.tables.note_written(key);
        }
        // A merge into main that somebody approved is a decision about
        // the change it merged.
        if let (MAIN_BRANCH, Some(head), Some(_)) =
            (commit.branch.as_str(), commit.merged, &commit.approved_by)
        {
            let branch = self.commits.get(&head).map(|merged| merged.branch.clone());
            self.decisions.push(Decision {
                decided: Decided::Approved(id),
                branch: branch.unwrap_or_default(),
                head,
                provenance: info.provenance.clone(),
                time: commit.time,
            });
        }
        let main_head = self.branches.get(MAIN_BRANCH).and_then(|head| head.commit);
        let heads = self
            .branches
            .iter()
            .map(|(name, head)| (name.as_str(), head.commit));
        self.waiting.committed(&info, main_head, heads);
        self.onces.note(commit, id);
        self.commits.insert(id, info);
        self.last_time = self.last_time.max(commit.time);
        Ok(id)
    }

    /// Puts the cells beside the tree of `branch` into it, if more wait
    /// than may.
    fn settle_past_what_may_wait(&mut self, branch: &str) {
        if let Some(head) = self.branches.get_mut(branch)
            && head.waiting_len() > self.cells_wait
        {
            head.settle();
        }
    }

    /// Lets up to `cells` cells wait beside each branch's tree once a
    /// record is applied, to enter it together. Every read is the same
    /// either way; one that needs the whole tree pays for putting the
    /// cells in unless [`Store::settle`] did first.
    pub fn let_cells_wait(&mut self, cells: usize) {
        self.cells_wait = cells;
        if cells == 0 {
            self.settle();
        }
    }

    /// Puts every cell beside a tree into it.
    pub fn settle(&mut self) {
        for head in self.branches.values_mut() {
            head.settle();
        }
    }

    /// How many cells wait beside the trees, not handed over.
    pub fn cells_waiting(&self) -> usize {
        self.branches.values().map(Head::waiting_len).sum()
    }

    /// Whether cells handed over are not in their tree yet.
    pub fn has_cells_entering(&self) -> bool {
        self.branches.values().any(Head::has_cells_entering)
    }

    /// Hands over the cells waiting beside the tree of the branch that
    /// has most, to be put in by [`Entering::enter`] anywhere and taken
    /// in with [`Store::take_in_entered`]: the store goes on writing
    /// meanwhile. `None` if no cell waits, or that branch's last ones
    /// are not in yet.
    pub fn hand_cells_over(&mut self) -> Option<Entering> {
        let (branch, head) = self
            .branches
            .iter_mut()
            .max_by_key(|(_, head)| head.waiting_len())?;
        head.hand_over(branch)
    }

    /// Takes in the tree made of cells handed over, unless they have
    /// entered since by another way. What is given back is what the
    /// store has no more use for, the tree before or the one brought:
    /// letting go of a tree can take as long as making it, so it is for
    /// the caller to drop where that holds nobody up.
    pub fn take_in_entered(&mut self, entered: Entered) -> Entered {
        match self.branches.get_mut(entered.branch()) {
            Some(head) => head.take_in(entered),
            None => entered,
        }
    }

    /// The cell `written` replaced on the branch of `info`, the commit
    /// that wrote it.
    fn replaced(&self, info: &CommitInfo, written: &Written) -> Option<Bytes> {
        match written.before.get() {
            Some(Before::Nothing) => None,
            Some(Before::Cell(cell)) => Some(cell.clone()),
            Some(Before::WrittenBy(id)) => {
                // Every cell in a tree or beside one was written by a
                // commit this store keeps, with that key among its
                // cells: a store that keeps no commits has no tree.
                let earlier = self
                    .commits
                    .get(id)
                    .and_then(|info| info.written(&written.key));
                debug_assert!(earlier.is_some(), "a cell names a commit that is not kept");
                Some(earlier?.cell.clone())
            }
            // Its cell is still beside the tree, the first of its key
            // among the cells it waits with: what it replaced is under
            // those. Commits on one branch are told apart by depth.
            None => {
                let head = self.branches.get(&info.branch)?;
                let is_earlier = |cell: &[u8]| {
                    let writer = self.commits.get(&writer_of(cell));
                    writer.is_some_and(|writer| writer.depth < info.depth)
                };
                head.under(&written.key, is_earlier).map(Bytes::from)
            }
        }
    }

    /// Sets or removes each key in the map of tables without history, in
    /// order.
    fn apply_puts(&mut self, puts: &[Edit]) {
        for edit in puts {
            self.plain.put(&edit.key, edit.value.as_deref());
            self.tables.note_written(&edit.key);
        }
    }

    fn live_entries(&self, state: &Tree) -> Vec<(Bytes, Bytes)> {
        state
            .iter()
            .filter_map(|(key, bytes)| {
                let value = self.reveal(key, decode_cell(bytes).value)?;
                Some((key.clone(), value))
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn storage_mut(&mut self) -> &mut S {
        self.log.storage_mut()
    }

    #[cfg(test)]
    pub(crate) fn clock_mut(&mut self) -> &mut C {
        &mut self.clock
    }
}

const REMOVED: u8 = 0;
const PRESENT: u8 = 1;
const COMMIT_ID_LEN: usize = 32;

fn new_commit(request: CommitRequest, time: u64, merged: Option<CommitId>) -> Commit {
    Commit {
        branch: request.branch,
        changes: request.edits,
        who: request.provenance.who,
        why: request.provenance.why,
        approved_by: request.provenance.approved_by,
        time,
        merged,
        once: request.once,
    }
}

fn refused(refusal: Refusal, table: &[u8]) -> StoreError {
    match refusal {
        Refusal::BadName => StoreError::BadTableName,
        Refusal::InUse => StoreError::TableInUse(table.to_vec()),
    }
}

/// The cells `commit` writes, sorted by key. Edits apply in order, so the
/// last edit of a key wins, and removing what is not live at that point
/// changes nothing and records nothing.
fn cells_of(
    head: &Head,
    commit: &Commit,
    id: &CommitId,
    is_latest: &dyn Fn(&[u8]) -> bool,
) -> Vec<(Bytes, Bytes)> {
    let mut written: BTreeMap<&[u8], Option<&[u8]>> = BTreeMap::new();
    for edit in &commit.changes {
        // Only a removal asks whether the key is live, and asking walks
        // the tree: a write that sets a key is not made to.
        let is_live = || match written.get(edit.key.as_slice()) {
            Some(value) => value.is_some(),
            None => {
                let held = if is_latest(&edit.key) {
                    head.latest.get(&edit.key).map(|cell| &**cell)
                } else {
                    head.held(&edit.key)
                };
                held.is_some_and(|bytes| decode_cell(bytes).value.is_some())
            }
        };
        if edit.value.is_none() && !is_live() {
            continue;
        }
        written.insert(&edit.key, edit.value.as_deref());
    }
    written
        .into_iter()
        .map(|(key, value)| (Arc::from(key), encode_cell(id, value)))
        .collect()
}

/// Each cell, with what it replaces as `before` finds it.
fn written_over(
    cells: &[(Bytes, Bytes)],
    before: impl Fn(&[u8]) -> Option<Before>,
) -> Vec<Written> {
    cells
        .iter()
        .map(|(key, cell)| Written {
            key: key.clone(),
            cell: cell.clone(),
            before: before(key).map_or_else(OnceLock::new, OnceLock::from),
        })
        .collect()
}

/// When this share of a tree's keys, one in so many, has to be put back,
/// the tree is built anew from its entries instead of changed key by key.
const REBUILD_SHARE: usize = 8;

/// `tree` with each key in `before` put back to the cell given, or taken
/// out where none is, built in one pass over both.
fn rebuilt(tree: &Tree, before: BTreeMap<Bytes, Option<Bytes>>) -> Tree {
    let mut entries = Vec::with_capacity(tree.len());
    let mut changed = before.into_iter().peekable();
    for (key, cell) in tree.iter() {
        while let Some((earlier, cell)) = changed.next_if(|(changed, _)| changed < key) {
            entries.extend(cell.map(|cell| (earlier, cell)));
        }
        match changed.next_if(|(changed, _)| changed == key) {
            Some((key, cell)) => entries.extend(cell.map(|cell| (key, cell))),
            None => entries.push((key.clone(), cell.into())),
        }
    }
    entries.extend(changed.filter_map(|(key, cell)| Some((key, cell?))));
    Tree::from_sorted(entries)
}

/// A cell in the tree: the commit id, then a flag, then the value if any.
fn encode_cell(commit: &CommitId, value: Option<&[u8]>) -> Bytes {
    let mut bytes = Vec::with_capacity(COMMIT_ID_LEN + 1 + value.map_or(0, <[u8]>::len));
    bytes.extend_from_slice(commit);
    match value {
        None => bytes.push(REMOVED),
        Some(value) => {
            bytes.push(PRESENT);
            bytes.extend_from_slice(value);
        }
    }
    Arc::from(bytes)
}

/// The value a cell holds, where it lies in the cell: `None` for a
/// removal.
fn cell_value(bytes: &[u8]) -> Option<&[u8]> {
    match bytes.get(COMMIT_ID_LEN..)?.split_first() {
        Some((&PRESENT, value)) => Some(value),
        _ => None,
    }
}

/// The commit that wrote a cell.
fn writer_of(cell: &[u8]) -> CommitId {
    cell[..COMMIT_ID_LEN]
        .try_into()
        .expect("a cell starts with a commit id")
}

/// Cells are only written by `encode_cell`, so their layout is known.
fn decode_cell(bytes: &[u8]) -> Cell {
    let (id, rest) = bytes.split_at(COMMIT_ID_LEN);
    let changed_by: CommitId = id.try_into().expect("a cell starts with a commit id");
    let value = match rest.split_first() {
        Some((&PRESENT, value)) => Some(Arc::from(value)),
        _ => None,
    };
    Cell {
        value,
        changed_by,
        erased: false,
    }
}

/// The first bytes of a commit id, in hex: enough to name it in practice.
pub fn short(id: &CommitId) -> String {
    hex(id)[..12].to_owned()
}

/// Whether `id` spelled in lowercase hex starts with `digits`, which are
/// lowercase hex digits.
fn starts_with_hex(id: &CommitId, digits: &[u8]) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    digits.len() <= id.len() * 2
        && digits.iter().enumerate().all(|(at, digit)| {
            let byte = id[at / 2];
            let nibble = if at % 2 == 0 { byte >> 4 } else { byte & 0x0f };
            HEX[usize::from(nibble)] == *digit
        })
}

pub fn hex(id: &CommitId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// Opens `value` for `key` with the keys in `ring`, or passes it through
/// when values are not encrypted. A value whose key is gone reads as
/// absent.
/// What `commit` adds to a record's payload, in bytes.
fn written_len(commit: &Commit) -> usize {
    commit_len(
        &commit.branch,
        &commit.who,
        &commit.why,
        commit.approved_by.as_deref(),
        commit.merged.is_some(),
        commit.once.as_deref(),
        &commit.changes,
    )
}

fn reveal(ring: Option<&Ring>, key: &[u8], value: Option<Bytes>) -> Option<Bytes> {
    match ring {
        None => value,
        Some(ring) => seal::open(ring, key, &value?),
    }
}

/// Every value in the log must be sealed under a key the key file holds.
/// Checked before anything is written, since a write could cut a key file
/// that only looks torn.
fn check_sealed(records: &[Record], ring: &Ring) -> Result<(), StoreError> {
    match keys_lacked(records, ring)?.len() {
        0 => Ok(()),
        missing => Err(StoreError::MissingKeys(missing)),
    }
}

/// The keys `records` are sealed under that `ring` lacks, each with the
/// subject it belongs to, in order of fingerprint. A key the records
/// themselves erase is not lacked: nothing reads under it afterwards.
fn keys_lacked(
    records: &[Record],
    ring: &Ring,
) -> Result<BTreeMap<Fingerprint, Vec<u8>>, StoreError> {
    let ring = ring.read();
    let mut missing = BTreeMap::new();
    let erased: HashSet<Fingerprint> = records
        .iter()
        .filter_map(|record| match record {
            Record::Erase(erase) => Some(erase.key_fingerprint),
            _ => None,
        })
        .collect();
    // Reads hold key names and no value.
    let written = || records.iter().filter_map(Record::without_reads);
    let commits = written().flat_map(|record| match record {
        Record::Branch(_)
        | Record::Erase(_)
        | Record::Table(_)
        | Record::Reject(_)
        | Record::Puts(_)
        | Record::Reads(_)
        | Record::WithReads { .. } => &[][..],
        Record::Commit(commit) => std::slice::from_ref(commit),
        Record::Group(commits) | Record::Batch { commits, .. } => commits.as_slice(),
    });
    let puts = written().flat_map(|record| match record {
        Record::Puts(puts) | Record::Batch { puts, .. } => puts.as_slice(),
        _ => &[][..],
    });
    for edit in commits.flat_map(|c| &c.changes).chain(puts) {
        let Some(value) = edit.value.as_ref() else {
            continue;
        };
        let fingerprint = seal::key_fingerprint(value).ok_or(StoreError::NotSealed)?;
        if !ring.contains_key(&fingerprint) && !erased.contains(&fingerprint) {
            missing
                .entry(fingerprint)
                .or_insert_with(|| seal::subject(&edit.key).to_vec());
        }
    }
    Ok(missing)
}

/// The reads a record carries, to hold again if the log refused it.
fn record_for_reads(record: &Record) -> crate::log::ReadBatch {
    record.reads().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::CommitInfo;

    /// What `Arc` keeps in front of the value: its two counts.
    const ARC_COUNTS: usize = 16;
    /// The allocator's size class a commit is meant to fit; the next is
    /// 320, a quarter more for every commit the store holds.
    const COMMIT_CLASS: usize = 256;

    #[test]
    fn a_commit_with_its_counts_fits_the_allocators_256_byte_class() {
        assert!(
            std::mem::size_of::<CommitInfo>() + ARC_COUNTS <= COMMIT_CLASS,
            "a commit takes {} bytes",
            std::mem::size_of::<CommitInfo>()
        );
    }
}
