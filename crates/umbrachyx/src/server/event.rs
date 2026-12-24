//! Connections served by a few threads, each waiting on many sockets at
//! once, instead of a thread per connection.
//!
//! A thread per connection is woken for every request and put back to
//! sleep after it; with more connections than processors the server spent
//! its time being scheduled. Here a thread asks the operating system which
//! of its sockets have something to read, and takes them in turn:
//!
//! 1. it reads each and carries out the commands, queueing the `SET`s;
//! 2. it sends each connection the replies that are ready.
//!
//! It never waits for a sync. One more thread does: it writes the `SET`s
//! every serving thread queued, as one group with one sync, and tells the
//! serving threads, which then send those replies. A serving thread that
//! waited for the sync itself would keep every other connection it serves
//! waiting too, and a read must never wait for a write. A connection's own
//! commands stay in order: one that is not a `SET` is not carried out
//! until the `SET`s before it are answered, so it reads what they wrote.
//!
//! `SET`s to a plain-async table wait for no sync, so the thread that
//! reads them holds them itself, those of one connection together, and
//! answers at once: handing each to the thread that writes and being
//! woken with the answer cost more than applying it, and the values are
//! sealed here, on every serving thread at once, where the store does
//! one thing at a time. A serving thread still never sleeps for them: if
//! they would have to wait, for another thread or for the disk, they go
//! to the thread that writes like the rest.
//!
//! Reads are answered from a view, on every serving thread at once, which
//! one thread serving every connection could not.
//!
//! A connection whose client does not read its replies is not read from
//! until it does, so the replies waiting for it stay bounded.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::TcpStream as StdStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use mio::net::TcpStream;
use mio::{Events, Interest, Poll, Token, Waker};

use super::resp::{self, Reply};
use super::session::Session;
use super::set::Conditional;
use super::{
    MAX_PENDING_OUT, Polled, READ_CHUNK, Server, Slot, Step, is_set, is_set_without_options,
    set_reply,
};
use crate::log::Edit;
use crate::store::{HeldEarly, Pending, PendingPut, READS_SYNC_WITHIN, Writer};

/// The token of the waker that announces new connections.
const WAKE: Token = Token(usize::MAX);
/// Events taken from the operating system at a time.
const EVENTS: usize = 1024;
/// `SET`s to plain-async tables held together at most, so that their
/// replies do not wait for a long pipeline's end.
const MAX_EARLY: usize = 256;
/// Bytes read from one connection before the others get their turn.
const READ_BUDGET: usize = 1024 * 1024;

/// How long a serving thread with nothing to do keeps asking for more
/// before it sleeps. A client that waits for each reply sends its next
/// request within a few tens of microseconds of getting one, and waking a
/// sleeping thread costs about as much again: asleep, the thread answered
/// one client about 37,000 times a second on the release machine, and
/// asking for this long first, about 55,000. Four times as long gave no
/// more and took processor time from the thread that writes.
const STAY_AWAKE: Duration = Duration::from_micros(50);

/// How long a serving thread stays awake on a machine with this many
/// processors. With one, the thread that looks holds the only processor
/// the client could use to send its next request: pinned to one
/// processor, one client got about 90,000 `GET`s a second from a thread
/// that looked first and 130,000 or more from one that slept at once.
fn stay_awake_with(processors: usize) -> Duration {
    if processors > 1 {
        STAY_AWAKE
    } else {
        Duration::ZERO
    }
}

/// How many of a serving thread's connections may wait for their `SET`s
/// to be written before the thread stops looking for more and sleeps at
/// once. What they wait for comes from the thread that writes, which wakes
/// this one; looking meanwhile only takes processor time from it and from
/// the thread that fills the tree. On a 4-processor x86 machine, with the
/// log on disk, sleeping from 32 left the rates from 8 to 32 clients
/// where they were, served 64 and 128 clients 4 to 13% faster, and used
/// 12 to 25% less processor time from 128. From 1 it lost a third of
/// the rate from 8 clients, and from 8 a tenth from 64.
const AWAITED_TO_SLEEP: usize = 32;

/// How long a serving thread keeps looking for more before it sleeps,
/// with `awaited` of its connections waiting for their `SET`s to be
/// written.
fn stay_awake_while(awaited: usize, stay_awake: Duration) -> Duration {
    if awaited >= AWAITED_TO_SLEEP {
        Duration::ZERO
    } else {
        stay_awake
    }
}

/// Whether a socket that gave less than was asked for can be left without
/// reading it again until it says it would block. On Unix every arrival is
/// a new event, so the second read, one system call a request, is saved.
/// On Windows a socket is only watched again once a read has said it would
/// block: left after a short read, it is never heard from again.
const HAS_EDGE_ON_ARRIVAL: bool = cfg!(unix);

/// Whether commits are queued for the thread that writes them.
#[derive(Default)]
pub(super) struct Queued {
    some: Mutex<bool>,
    told: Condvar,
}

impl Queued {
    pub(super) fn tell(&self) {
        *self.some.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.told.notify_one();
    }

    /// Sleeps until told, or until `deadline` if there is one.
    fn wait(&self, deadline: Option<Instant>) {
        let mut some = self.some.lock().unwrap_or_else(PoisonError::into_inner);
        while !*some {
            let Some(deadline) = deadline else {
                some = self.told.wait(some).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            some = self
                .told
                .wait_timeout(some, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *some = false;
    }
}

/// Starts the thread that writes the commits the serving threads queue,
/// and wakes them once each group is durable. It also keeps the promise
/// of plain-async tables: a put answered before it was on disk is written
/// within `sync_every` of the oldest one waiting.
pub(super) fn spawn_writer(
    writer: Writer,
    queued: Arc<Queued>,
    wakers: Vec<ToWake>,
    sync_every: Duration,
) -> io::Result<()> {
    thread::Builder::new()
        .name("resp commits".to_owned())
        .spawn(move || {
            // When the oldest put not yet on disk must be, and the
            // oldest read whose record is not.
            let mut due: Option<Instant> = None;
            let mut reads_due: Option<Instant> = None;
            loop {
                queued.wait(earliest(due, reads_due));
                let wake = || {
                    for waker in &wakers {
                        waker.wake_if_out();
                    }
                };
                // Woken after each group: its replies need not wait for
                // the groups queued behind it to reach the disk too.
                let mut has_woken = false;
                writer.write_queued_then(&mut || {
                    wake();
                    has_woken = true;
                });
                // Another thread may have written what was queued, for a
                // question it asked: the replies are ready all the same.
                if !has_woken {
                    wake();
                }
                due = sync_when_due(&writer, due, sync_every);
                reads_due = sync_reads_when_due(&writer);
            }
        })
        .map(drop)
}

/// Writes the puts answered before they were on disk once `due` has come,
/// and returns when the ones still waiting must be written.
fn sync_when_due(writer: &Writer, due: Option<Instant>, sync_every: Duration) -> Option<Instant> {
    if writer.lost_answered_puts() {
        // A commit or a put that carried them found the disk gone.
        stop_ahead_of_the_disk("a write that carried them failed");
    }
    if !writer.has_unsynced_puts() {
        return None;
    }
    let due = due.unwrap_or_else(|| Instant::now() + sync_every);
    if Instant::now() < due && !writer.should_sync_puts_now() {
        return Some(due);
    }
    let started = Instant::now();
    match writer.sync_puts() {
        Ok(()) => {}
        // Whoever stopped the committer had it write what was held.
        Err(crate::store::StoreError::Stopped) => return None,
        Err(error) => stop_ahead_of_the_disk(&error.to_string()),
    }
    if writer.should_sync_puts_now() {
        // As many came while the disk took those as are worth writing
        // at once.
        return Some(started);
    }
    // Puts answered while the disk took those are held now, the oldest
    // since the sync began.
    writer.has_unsynced_puts().then(|| started + sync_every)
}

/// The sooner of two times, if there is either.
fn earliest(first: Option<Instant>, second: Option<Instant>) -> Option<Instant> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.min(second)),
        (first, second) => first.or(second),
    }
}

/// Writes the records of reads answered under a token once the oldest
/// of them has waited [`READS_SYNC_WITHIN`], and returns when the next
/// must be. While writes come, each carries the reads noted before it,
/// so the oldest waiting is never that old and nothing is synced alone:
/// a sync of reads alone holds up every write that comes during it. A
/// failure is said and the server goes on: the log then takes no more
/// records, so every read under a token is refused from then on rather
/// than answered unrecorded.
fn sync_reads_when_due(writer: &Writer) -> Option<Instant> {
    let due = writer.oldest_pending_read()? + READS_SYNC_WITHIN;
    if Instant::now() < due {
        return Some(due);
    }
    match writer.sync_reads() {
        Ok(()) | Err(crate::store::StoreError::Stopped) => {}
        Err(error) => eprintln!("umbrachyx: reads could not be recorded: {error}"),
    }
    writer
        .oldest_pending_read()
        .map(|oldest| oldest + READS_SYNC_WITHIN)
}

/// Ends the process: writes were answered that the disk refused, so
/// memory holds values no restart will bring back. Serving them on would
/// show readers a state that was never kept; stopping loses exactly what
/// a plain-async table says a failure may lose.
fn stop_ahead_of_the_disk(error: &str) -> ! {
    eprintln!(
        "umbrachyx: stopping: puts to plain-async tables were answered and could not be \
         written to the log ({error}); they are lost"
    );
    std::process::exit(1)
}

/// One thread's end of the server: where new connections are handed to it.
pub(super) struct Handle {
    incoming: Sender<(StdStream, Slot)>,
    waker: Arc<Waker>,
    has_out: Arc<AtomicBool>,
}

/// How the thread that writes wakes a serving thread once a group is on
/// disk: only if the serving thread has `SET`s out. Woken with none, it
/// found nothing to send and stayed awake looking for work, on
/// processors the others needed.
pub(super) struct ToWake {
    waker: Arc<Waker>,
    has_out: Arc<AtomicBool>,
}

impl ToWake {
    fn wake_if_out(&self) {
        // The serving thread raises it before it queues anything, and
        // lowers it only once nothing it queued is unanswered.
        if self.has_out.load(Ordering::SeqCst) {
            // A failed wake leaves the replies for the next one.
            let _ = self.waker.wake();
        }
    }
}

impl Handle {
    pub(super) fn waker(&self) -> ToWake {
        ToWake {
            waker: Arc::clone(&self.waker),
            has_out: Arc::clone(&self.has_out),
        }
    }

    /// Hands a connection to the thread. If the thread is gone, the
    /// connection is dropped, which closes it.
    pub(super) fn give(&self, stream: StdStream, slot: Slot) {
        if self.incoming.send((stream, slot)).is_ok() {
            // A failed wake leaves the connection waiting for the next one.
            let _ = self.waker.wake();
        }
    }
}

/// Starts a thread that serves the connections given to it.
pub(super) fn spawn(server: Server, number: usize) -> io::Result<Handle> {
    let poll = Poll::new()?;
    let waker = Arc::new(Waker::new(poll.registry(), WAKE)?);
    let (incoming, received) = mpsc::channel();
    let has_out = Arc::new(AtomicBool::new(false));
    let mut serving = Loop {
        has_out: Arc::clone(&has_out),
        server,
        poll,
        incoming: received,
        connections: HashMap::new(),
        awaiting: HashSet::new(),
        next_token: 0,
        chunk: vec![0; READ_CHUNK],
        stay_awake: stay_awake_with(thread::available_parallelism().map_or(1, usize::from)),
    };
    thread::Builder::new()
        .name(format!("resp loop {number}"))
        .spawn(move || serving.run())?;
    Ok(Handle {
        incoming,
        waker,
        has_out,
    })
}

struct Connection {
    stream: TcpStream,
    session: Session,
    /// Bytes read and not yet parsed into whole commands.
    input: Vec<u8>,
    /// Replies not yet sent, from `sent` on.
    out: Vec<u8>,
    sent: usize,
    /// `SET`s queued and not yet answered, in order, and any reply that
    /// has to go out after one of them.
    unanswered: VecDeque<Outgoing>,
    /// Close once the replies are sent: the client hung up, or sent
    /// something that is not the protocol.
    is_closing: bool,
    /// The socket would not take more; nothing is read until it does.
    is_blocked: bool,
    /// Whole commands may be waiting in `input`: carrying them out stopped
    /// for the replies to be sent first.
    has_backlog: bool,
    /// A command that is not a `SET` waits in `input` for the `SET`s
    /// before it to be answered.
    is_waiting: bool,
    /// The socket said it has no more, and has not said otherwise
    /// since: reading it again would only hear the same.
    is_drained: bool,
    /// `SET`s to plain-async tables read and not yet held.
    early: Vec<Edit>,
    /// Whether the thread that writes has to be told: puts are held
    /// that it must have on disk in time, and it counts from when it
    /// hears.
    must_tell: bool,
    _slot: Slot,
}

/// A reply on its way, in the order its command came.
enum Outgoing {
    /// A `SET` being written.
    Waiting(Pending),
    /// A `SET` whose value this thread sealed, being written, with the
    /// value in the clear to send it again (see `Step::SentSealed`).
    WaitingSealed(Pending, Vec<u8>),
    /// A `SET` to a table that keeps no history, being written.
    WaitingPut(PendingPut),
    /// A `SET` with a precondition, being written or refused.
    WaitingIf(Box<Conditional>),
    /// A reply held back behind one.
    Ready(Reply),
}

/// What became of a connection after its replies were sent.
enum Sent {
    /// Everything went out.
    All,
    /// The socket is full; the rest goes when it can take more.
    Part,
    /// The connection is done, or broken.
    Close,
}

struct Loop {
    server: Server,
    poll: Poll,
    incoming: Receiver<(StdStream, Slot)>,
    connections: HashMap<usize, Connection>,
    /// The connections with `SET`s being written.
    awaiting: HashSet<usize>,
    /// Whether this thread may have `SET`s being written: raised while it
    /// takes its turns, and left raised while any connection awaits one.
    has_out: Arc<AtomicBool>,
    next_token: usize,
    /// What a read fills, shared by every connection.
    chunk: Vec<u8>,
    /// How long to keep looking for more before sleeping.
    stay_awake: Duration,
}

impl Loop {
    fn run(&mut self) {
        let mut events = Events::with_capacity(EVENTS);
        // Connections with more to read than their turn allowed, or with
        // commands held back; they are taken again without waiting.
        let mut again: Vec<usize> = Vec::new();
        loop {
            let has_work = !again.is_empty();
            if let Err(error) = self.wait(&mut events, has_work) {
                if error.kind() != io::ErrorKind::Interrupted {
                    eprintln!("umbrachyx: waiting for connections: {error}");
                }
                continue;
            }
            let mut ready = std::mem::take(&mut again);
            for event in &events {
                if event.token() == WAKE {
                    // New connections, or commits written: either way the
                    // connections with SETs out are worth another look.
                    self.adopt(&mut ready);
                    ready.extend(&self.awaiting);
                } else {
                    let token = event.token().0;
                    if let Some(connection) = self.connections.get_mut(&token) {
                        connection.is_drained = false;
                    }
                    ready.push(token);
                }
            }
            ready.sort_unstable();
            ready.dedup();
            self.take_turns(&ready, &mut again);
        }
    }

    /// Fills `events` with what the sockets have to say. With work left
    /// over it only looks; otherwise it keeps looking for `stay_awake`
    /// and then sleeps until something arrives.
    fn wait(&mut self, events: &mut Events, has_work: bool) -> io::Result<()> {
        if has_work {
            return self.poll.poll(events, Some(Duration::ZERO));
        }
        let stay_awake = stay_awake_while(self.awaiting.len(), self.stay_awake);
        let idle_since = Instant::now();
        while idle_since.elapsed() < stay_awake {
            self.poll.poll(events, Some(Duration::ZERO))?;
            if !events.is_empty() {
                return Ok(());
            }
            std::hint::spin_loop();
        }
        self.poll.poll(events, None)
    }

    /// Delivers what was written, reads, and replies, for each ready
    /// connection.
    fn take_turns(&mut self, ready: &[usize], again: &mut Vec<usize>) {
        // Raised before anything is queued: a group written meanwhile,
        // by a sync another thread asked for, wakes this one too.
        self.has_out.store(true, Ordering::SeqCst);
        self.send_and_read(ready, again);
        self.has_out
            .store(!self.awaiting.is_empty(), Ordering::SeqCst);
    }

    /// What [`Loop::take_turns`] does for each ready connection.
    fn send_and_read(&mut self, ready: &[usize], again: &mut Vec<usize>) {
        let mut has_queued = false;
        for token in ready {
            if let Some(connection) = self.connections.get_mut(token) {
                has_queued |= connection.deliver(&self.server);
                let before = connection.unanswered.len();
                connection.read(&self.server, &mut self.chunk);
                has_queued |= connection.unanswered.len() > before;
                has_queued |= std::mem::take(&mut connection.must_tell);
            }
        }
        if has_queued {
            self.server.queued.tell();
        }
        for token in ready {
            let Some(connection) = self.connections.get_mut(token) else {
                continue;
            };
            if connection.unanswered.is_empty() {
                self.awaiting.remove(token);
            } else {
                self.awaiting.insert(*token);
            }
            let was_blocked = connection.is_blocked;
            let is_done = connection.is_closing && connection.unanswered.is_empty();
            match connection.send() {
                Sent::All if is_done => self.close(*token),
                Sent::All => {
                    connection.is_blocked = false;
                    if was_blocked {
                        // Nothing was heard from it while it was only
                        // watched for room to write.
                        connection.is_drained = false;
                    }
                    if was_blocked && !self.listen(*token, Interest::READABLE) {
                        continue;
                    }
                    let connection = &self.connections[token];
                    if was_blocked || connection.has_backlog {
                        again.push(*token);
                    }
                }
                Sent::Part => {
                    connection.is_blocked = true;
                    if !was_blocked {
                        self.listen(*token, Interest::WRITABLE);
                    }
                }
                Sent::Close => self.close(*token),
            }
        }
    }

    /// Takes the connections handed over since the last wake.
    fn adopt(&mut self, ready: &mut Vec<usize>) {
        while let Ok((stream, slot)) = self.incoming.try_recv() {
            let mut stream = TcpStream::from_std(stream);
            let token = self.next_token;
            self.next_token = (self.next_token + 1) % WAKE.0;
            let registered =
                self.poll
                    .registry()
                    .register(&mut stream, Token(token), Interest::READABLE);
            if let Err(error) = registered {
                eprintln!("umbrachyx: a connection could not be watched: {error}");
                continue;
            }
            self.connections.insert(
                token,
                Connection {
                    stream,
                    session: Session::new(),
                    input: Vec::new(),
                    out: Vec::new(),
                    sent: 0,
                    unanswered: VecDeque::new(),
                    is_closing: false,
                    is_blocked: false,
                    has_backlog: false,
                    is_waiting: false,
                    is_drained: false,
                    early: Vec::new(),
                    must_tell: false,
                    _slot: slot,
                },
            );
            // It may have sent something before it was watched.
            ready.push(token);
        }
    }

    /// Changes what a connection is watched for. Closes it and answers
    /// `false` if that fails.
    fn listen(&mut self, token: usize, interest: Interest) -> bool {
        let Some(connection) = self.connections.get_mut(&token) else {
            return false;
        };
        let watched =
            self.poll
                .registry()
                .reregister(&mut connection.stream, Token(token), interest);
        if watched.is_err() {
            self.close(token);
        }
        watched.is_ok()
    }

    fn close(&mut self, token: usize) {
        self.awaiting.remove(&token);
        if let Some(mut connection) = self.connections.remove(&token) {
            // The socket closes when dropped; not being watched any more
            // only matters if that somehow fails.
            let _ = self.poll.registry().deregister(&mut connection.stream);
        }
    }
}

impl Connection {
    /// Moves to `out` the replies of the `SET`s written since the last
    /// look, and what was held back behind them, as far as they are ready.
    ///
    /// Returns whether it queued a write for the thread that writes: a
    /// `SET` sent again.
    fn deliver(&mut self, server: &Server) -> bool {
        let mut has_queued = false;
        while let Some(front) = self.unanswered.front_mut() {
            match front {
                Outgoing::Waiting(pending) => match pending.poll() {
                    Some(answer) => set_reply(answer).write_to(&mut self.out),
                    None => return has_queued,
                },
                Outgoing::WaitingSealed(pending, value) => {
                    match server.poll_sealed(pending, value, &self.session) {
                        Polled::Answered(reply) => reply.write_to(&mut self.out),
                        Polled::SentAgain(again) => {
                            *front = Outgoing::Waiting(again);
                            has_queued = true;
                            continue;
                        }
                        Polled::NotYet => return has_queued,
                    }
                }
                Outgoing::WaitingPut(pending) => match pending.poll() {
                    Some(answer) => set_reply(answer).write_to(&mut self.out),
                    None => return has_queued,
                },
                Outgoing::WaitingIf(conditional) => match conditional.poll() {
                    Some(reply) => reply.write_to(&mut self.out),
                    None => return has_queued,
                },
                Outgoing::Ready(reply) => reply.write_to(&mut self.out),
            }
            self.unanswered.pop_front();
        }
        has_queued
    }

    /// Reads what has arrived and carries out the whole commands in it.
    /// Stops at the read budget, and reads nothing while replies wait for
    /// the client to take them, nor while a command waits for the `SET`s
    /// before it.
    fn read(&mut self, server: &Server, chunk: &mut [u8]) {
        if self.is_blocked || self.is_closing {
            return;
        }
        if self.has_backlog || self.is_waiting {
            self.execute(server);
        }
        if self.is_drained {
            return;
        }
        let mut budget = READ_BUDGET;
        while !self.has_backlog && !self.is_waiting && !self.is_closing && budget > 0 {
            match self.stream.read(chunk) {
                Ok(0) => self.is_closing = true,
                Ok(read) => {
                    self.input.extend_from_slice(&chunk[..read]);
                    self.execute(server);
                    if HAS_EDGE_ON_ARRIVAL && read < chunk.len() {
                        // The socket had no more: it will say when it does.
                        self.is_drained = true;
                        return;
                    }
                    budget = budget.saturating_sub(read);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.is_drained = true;
                    return;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    // Broken: there is nobody to send the replies to.
                    self.out.clear();
                    self.sent = 0;
                    self.unanswered.clear();
                    self.is_closing = true;
                }
            }
        }
        // Out of budget with the socket not drained: no new event will
        // come for what is already there.
        self.has_backlog |= budget == 0;
    }

    /// Carries out the whole commands in `input`. Stops when the replies
    /// waiting to be sent are many enough that they should go first, and
    /// at a command that is not a `SET` while `SET`s before it are still
    /// being written: it must read what they wrote.
    fn execute(&mut self, server: &Server) {
        self.has_backlog = false;
        self.is_waiting = false;
        let mut used = 0;
        let result = loop {
            if self.out.len() - self.sent >= MAX_PENDING_OUT {
                self.has_backlog = true;
                break Ok(());
            }
            match resp::parse(&self.input[used..]) {
                Ok(Some((command, _))) if !is_set(&command) && !self.unanswered.is_empty() => {
                    self.is_waiting = true;
                    break Ok(());
                }
                Ok(Some((command, len))) => {
                    // A `SET` with options is queued as it is carried
                    // out, and the ones held back here came before it.
                    if !is_set_without_options(&command) || self.early.len() >= MAX_EARLY {
                        self.hold_early(server);
                        if !is_set(&command) && !self.unanswered.is_empty() {
                            // They went to the thread that writes after
                            // all, and the command waits for them.
                            self.is_waiting = true;
                            break Ok(());
                        }
                    }
                    used += len;
                    match server.execute(&command, &mut self.session) {
                        Some(Step::Early(put)) => self.early.push(put),
                        Some(Step::Sent(commit)) => {
                            // Replies go out in the order asked.
                            self.hold_early(server);
                            self.unanswered.push_back(Outgoing::Waiting(commit));
                        }
                        Some(Step::SentSealed(commit, value)) => {
                            self.hold_early(server);
                            let sealed = Outgoing::WaitingSealed(commit, value);
                            self.unanswered.push_back(sealed);
                        }
                        Some(Step::Put(put)) => {
                            self.hold_early(server);
                            self.unanswered.push_back(Outgoing::WaitingPut(put));
                        }
                        Some(Step::Conditional(conditional)) => {
                            self.unanswered.push_back(Outgoing::WaitingIf(conditional));
                        }
                        Some(Step::Reply(reply)) => self.reply(reply),
                        None => {}
                    }
                }
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        self.hold_early(server);
        self.input.drain(..used);
        if let Err(error) = result {
            self.reply(Reply::Error(format!("ERR {error}")));
            self.is_closing = true;
        }
    }

    /// Holds the `SET`s to plain-async tables read so far and answers
    /// them, on this thread; or queues them for the thread that writes,
    /// if they would have to wait.
    fn hold_early(&mut self, server: &Server) {
        if self.early.is_empty() {
            return;
        }
        let puts = std::mem::take(&mut self.early);
        let count = puts.len();
        let has_writes_out = !self.unanswered.is_empty();
        match server.writer.hold_early(puts, has_writes_out) {
            Ok(HeldEarly::Held { must_tell }) => {
                self.must_tell |= must_tell;
                for _ in 0..count {
                    self.reply(Reply::Simple("OK"));
                }
            }
            Ok(HeldEarly::Refused(error)) => {
                let reply = set_reply::<()>(Err(error));
                for _ in 0..count {
                    self.reply(reply.clone());
                }
            }
            Err(puts) => {
                for put in puts {
                    let put = server.writer.put_sealed(vec![put]);
                    self.unanswered.push_back(Outgoing::WaitingPut(put));
                }
            }
        }
    }

    /// Sends `reply` now, or after the `SET`s still being written.
    fn reply(&mut self, reply: Reply) {
        if self.unanswered.is_empty() {
            reply.write_to(&mut self.out);
        } else {
            self.unanswered.push_back(Outgoing::Ready(reply));
        }
    }

    /// Sends the replies waiting, as far as the socket takes them.
    fn send(&mut self) -> Sent {
        while self.sent < self.out.len() {
            match self.stream.write(&self.out[self.sent..]) {
                Ok(0) => return Sent::Close,
                Ok(written) => self.sent += written,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Sent::Part,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Sent::Close,
            }
        }
        self.out.clear();
        self.sent = 0;
        Sent::All
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A serving thread with no `SET` being written is left asleep when
    /// a group is written; one with some is woken.
    #[test]
    fn only_a_thread_with_sets_out_is_woken_by_a_written_group() {
        let mut poll = Poll::new().expect("a poll");
        let waker = Arc::new(Waker::new(poll.registry(), WAKE).expect("a waker"));
        let has_out = Arc::new(AtomicBool::new(false));
        let to_wake = ToWake {
            waker,
            has_out: Arc::clone(&has_out),
        };
        let mut events = Events::with_capacity(4);

        to_wake.wake_if_out();
        poll.poll(&mut events, Some(Duration::ZERO)).expect("poll");
        assert!(events.is_empty(), "nothing out, nothing to wake for");

        has_out.store(true, Ordering::SeqCst);
        to_wake.wake_if_out();
        poll.poll(&mut events, Some(Duration::from_secs(1)))
            .expect("poll");
        assert!(events.iter().any(|event| event.token() == WAKE));
    }

    #[test]
    fn a_thread_stays_awake_only_where_another_processor_can_run_the_client() {
        assert_eq!(stay_awake_with(1), Duration::ZERO);
        assert_eq!(stay_awake_with(2), STAY_AWAKE);
        assert_eq!(stay_awake_with(64), STAY_AWAKE);
    }

    #[test]
    fn a_thread_sleeps_at_once_while_many_of_its_connections_await_the_disk() {
        assert_eq!(stay_awake_while(0, STAY_AWAKE), STAY_AWAKE);
        assert_eq!(
            stay_awake_while(AWAITED_TO_SLEEP - 1, STAY_AWAKE),
            STAY_AWAKE
        );
        assert_eq!(
            stay_awake_while(AWAITED_TO_SLEEP, STAY_AWAKE),
            Duration::ZERO
        );
        assert_eq!(
            stay_awake_while(10 * AWAITED_TO_SLEEP, STAY_AWAKE),
            Duration::ZERO
        );
    }

    #[test]
    fn a_thread_that_never_stays_awake_does_not_start_to() {
        assert_eq!(stay_awake_while(0, Duration::ZERO), Duration::ZERO);
    }
}
