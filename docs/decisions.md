# Decisions

Technical choices that shape the code, and why they were made. A technology
without an entry here is not adopted.

## Dependencies

| Crate | Used for | Why this one |
|---|---|---|
| `crc32fast` | Checksum on every log record, so a torn or damaged record is detected on recovery | Widely used and maintained, MIT OR Apache-2.0, no dependencies beyond `cfg-if`. Hardware-accelerated where available, so the check costs little on the write path. A checksum is too small a thing to justify writing and verifying our own |
| `rustix` (dev, Unix only) | A plain `fsync` in the sync latency example, to compare it with `F_FULLFSYNC` | std has no way to call a plain `fsync` on macOS. Maintained by the Bytecode Alliance, Apache-2.0 / MIT, and safe to call, where `libc` would need `unsafe`. Not linked into the library |
| `blake3` | The hash that names every node of the tree, so equal hashes mean equal content and a diff can skip shared subtrees | Collision resistance is required: a diff or a sync between replicas trusts that equal hashes mean equal data. CC0 / Apache-2.0, maintained by its authors. |
| `biscuit-auth` | Capability tokens: what a caller may read or write, carried by the caller | Tokens can be narrowed offline by whoever holds them and never widened, and are verified with a public key, so nothing secret sits on the side that checks them. Writing an authorization scheme ourselves would need its own security review. Apache-2.0, maintained under the Eclipse Foundation. Default features are off; `datalog-macro` stays on because 6.0.0 does not build without it. Through `p256` it pulls in `crypto-bigint` 0.5.5, which has a timing advisory (RUSTSEC-2026-0387); Umbrachyx signs only with Ed25519 and P-256 is only ever verified, on public data, so the advisory is ignored in `.cargo/audit.toml` until `biscuit-auth` moves to a fixed version |
| `serde_json` | Reading and writing the JSON-RPC messages of the MCP session | The de facto JSON crate for Rust, MIT OR Apache-2.0, maintained by the serde authors. It was already built as a dependency of `biscuit-auth`, so it adds no crate. Used through `Value` only, without derive macros. The MCP protocol itself is written here rather than taken from the official Rust SDK, which runs on an async runtime the server does not use; the part served is four methods |
| `getrandom` | The random bytes of each subject's encryption key | The operating system's random source, nothing else: the smallest way to get key material. MIT OR Apache-2.0, maintained by the rust-random project, and already built as a dependency of `biscuit-auth` at the same version, so it adds no crate |
| `aes`, `ctr`, `dbl`, and their trait `cipher` | Encrypting each value under its subject's key, so that destroying the key erases the subject | The parts of deterministic authenticated encryption (AES-SIV, RFC 5297) from RustCrypto, MIT OR Apache-2.0, maintained together. Deterministic is what the store needs: equal values must stay equal once encrypted for the tree, diffs and merges to work unchanged, and AES-SIV is built to be used that way rather than with a nonce we would have to invent. The store puts them together itself (`store/siv.rs`) rather than through RustCrypto's `aes-siv`, which does the same with the same parts and repeats for every value the work that depends only on the key; see "Sealing sets a key up once" under "The store". They were already built as `aes-siv`'s own dependencies, so nothing new is compiled |
| `subtle` | Comparing a sealed value's tag with the one worked out, in the same time wherever they differ | The comparison RustCrypto's own crates use, BSD-3-Clause, no dependencies, already built as a dependency of theirs |
| `aes-siv` (dev) | What `store/siv.rs` is checked against in its tests, byte for byte | RustCrypto's AES-SIV, Apache-2.0 OR MIT, tested by its authors against Project Wycheproof's vectors. Not in the binary |
| `mio` | Asking the operating system which of many sockets are ready, so a few threads serve every connection | epoll, kqueue and Windows' completion ports behind one small interface, and nothing else: no runtime, no executor. Written against each by hand it would be three implementations to keep correct. MIT, maintained by the Tokio project and the layer Tokio itself stands on; features `os-poll` and `net` only |
| `tikv-jemallocator` (binary only, not on Windows) | The `umbrachyx` binary's memory allocator | Every write copies and hashes tree nodes, each hash into a fresh buffer. With glibc's malloc, the C library took 12% of the server's time under SETs; with jemalloc, 6%, and pipelined SETs ran 10 to 18% faster in a Linux virtual machine ([`bench/results/2026-11-09-linux-vm-node-hash/`](../bench/results/2026-11-09-linux-vm-node-hash/)). jemalloc is the allocator Valkey and Redis build with, maintained by the TiKV project, MIT / Apache-2.0 for the Rust part and BSD-2-Clause for jemalloc. It is C built from source, so building needs a C compiler and `make`. mimalloc was measured too and was no faster without the change to hashing; it was not tried with it. Memory per write did not change with either. The library and its tests keep the system allocator; it does not build with the MSVC toolchain, so Windows keeps it too. **On Linux the binary asks jemalloc for transparent huge pages** (`thp:always,metadata_thp:always`, compiled in). A write copies a path of tree nodes that lie all over the heap, and with 4 KiB pages much of a commit was the processor finding those pages. On the release machine, three rounds taken in turn, a commit went from 14.4–14.7 µs to 11.1–11.3 µs written one at a time and from 14.3–14.6 µs to 9.4–9.6 µs written 64 to a sync; `SET`s sent 64 at a time rose 16%, overwrites 22%, one client's durable `SET`s 7%; `GET`s did not change; memory with a million keys and their history rose 1.3% ([`bench/results/2026-11-14-aws-m6id.xlarge/huge-pages.txt`](../bench/results/2026-11-14-aws-m6id.xlarge/huge-pages.txt)). The cost is at the small end: a server that has just started holds about 16 MiB instead of 4 MiB, and about 14 MiB more after 20,000 writes (a Linux virtual machine on a laptop), because memory now comes 2 MiB at a time. Valkey advises turning huge pages off because its snapshots fork the process and a write then copies a whole huge page; Umbrachyx never forks. It does nothing where the kernel's `transparent_hugepage/enabled` is `never` (Ubuntu's default, `madvise`, is enough), and `_RJEM_MALLOC_CONF=thp:default,metadata_thp:disabled` turns it off for one run. Not measured: a machine whose memory is too fragmented to give huge pages, where the kernel quietly gives small ones. A test asks the allocator of the built binary whether the setting took effect, since a misspelled setting would build and run without it |
| `rustls` | TLS 1.3 between a primary and its replicas, each end showing a certificate | Writing a protocol like this ourselves is out of the question, and the choice is between this and binding OpenSSL: `rustls` is written in Rust, has no older protocol versions to switch off by mistake, and needs no library installed on the machine. Apache-2.0 OR ISC OR MIT, maintained by its own project with regular releases. Default features are off: `std`, one cryptography provider, and `prefer-post-quantum`; TLS 1.2 is not compiled in. It reads PEM files itself (`rustls-pki-types`), so no crate is added for that. The provider is `aws-lc-rs`, the one `rustls` uses by default: maintained by AWS, ISC AND (Apache-2.0 OR ISC), and with it the two ends agree keys with a post-quantum exchange combined with the classical one (a test names the exchange a connection settled on), which matters for a connection that carries encryption keys someone could record today. `ring`, the other provider, builds with less (no C library of that size) but had no release for over a year when this was chosen and has no post-quantum exchange. The cost: a C library compiled with the build, on every platform |
| `rcgen` (dev) | Making throwaway certificates inside the TLS tests | The tests need an authority and certificates signed by it, and by another, to show who is refused. Made in memory by each test and gone with it, so no private key is ever a file in the repository. MIT OR Apache-2.0, maintained by the `rustls` project. Not linked into the library or the binary |

## The log

- **A write is acknowledged only after its record is synced.** The log is the
  source of truth; the tree and the history are rebuilt from it. One kind
  of table is declared out of this, by name and by whoever declares it: a
  `plain-async` table, whose writes are answered first and synced within
  a stated time ([Tables that keep no
  history](#tables-that-keep-no-history-plain-and-plain-async)). Nothing
  else is ever answered first, and a table is never moved into that kind
  once it holds a key.
- **Syncing uses `File::sync_data`**, which is `fdatasync` on Linux,
  `fcntl(F_FULLFSYNC)` on macOS and `FlushFileBuffers` on Windows. A plain
  `fsync` on macOS does not reach the disk.
- **Durability is tested on Linux, macOS and Windows.** Most machines this is
  meant to run on are Windows, so it is a target in CI, not inferred from
  Linux. On Windows the directory entry of a new log file is not flushed
  separately, because a directory cannot be opened as a file there; NTFS
  journals it as metadata.
- **A failed sync stops the log from accepting writes.** After a failed sync
  the state of unsynced bytes is unknown, and retrying could acknowledge data
  that was lost.
- **A damaged record at the end of the log is cut off; damage anywhere else
  stops the log from opening.** Appends are synchronous, so only the end can
  be torn by a crash. When a record does not check out, recovery looks for a
  whole, checked record anywhere after it: if one exists, acknowledged data
  was damaged and the log refuses to open rather than dropping it. Damage
  inside the very last record cannot be told apart from a torn write.
- **A server's log is zeroed ahead of its records, 16 MiB at a time.** A
  sync of a file that grows waits mostly for the file system, which has to
  record the new length and the new blocks; the record's own bytes are the
  small part. A record written over zeros that are already on the disk
  changes neither, so the sync has only those bytes to make durable. In a
  Linux virtual machine an append and its sync took 152 µs on a growing
  file and 46 to 55 µs on a zeroed one, and over the server a durable `SET`
  from one client went from about 5,000 a second to about 10,300, where
  Valkey with `appendfsync always`, whose file grows, did about 5,150
  (the release machine has not measured this yet). The promise is the one
  above: nothing is acknowledged before its sync returns. The zeros and
  the file's new length are synced when each 16 MiB is reserved, before
  any record goes into it.
  - **The end of the records is found as a torn end always was.** No
    record has a length of zero, so the zeros check out as no record, and
    no whole record starts among them. A write a power cut tore now sits
    in front of zeros instead of at the end of the file; it is cut the same
    way, by zeroing it in place, and the reserve stays.
  - **A record that ends in zero bytes and lost only those reads as
    written**, because over zeros it is the same bytes. It was never
    acknowledged, and an unacknowledged record may survive a crash, as
    before.
  - **Half the seeds of the log's simulation run on such a file**, through
    the same power cuts, torn sectors and bit flips; reading an all-zero
    end as damage fails the second seed.
  - **Only `serve` reserves.** Other commands write once and leave; they
    open the log as it is and cut the zeros a server left, and the next
    server reserves again. Reserving costs one write of 16 MiB and a sync,
    a pause of some milliseconds every few hundred thousand writes, which
    will show in the slowest writes; reserving ahead on another thread
    would remove it and is not built.
  - **What it does not change:** on a file system that can show stale
    blocks after a crash, a file that grew could already end in bytes of
    an older file. Zeroing and syncing before use narrows that to a crash
    during the reserving itself.
- **A log file starts with 80 bytes that say what it is.** That it is a
  log, in which layout, a name the log was given when it was made
  (sixteen random bytes), when that was, and where in the log the file
  begins: how many records come before it and the chain over them, both
  with a checksum. Records follow as before. Without it, another file or
  a log from a later version could only be reported as damage.
  - **A log is one file today, and it begins at record 0.** The header
    already says where a file begins so that a log can later be laid out
    in several files (to back up by copying the closed ones, to read old
    history from disk instead of holding it in memory, to rewrite a part
    without the whole) and a log written now is simply the first of
    them. **From the first released version on, a later version opens
    what an earlier one wrote.** The layout may still change; a log must
    not become unreadable.
  - **Only a file that holds no record is started as a new log**:
    nothing, zeros reserved ahead, or a header a crash cut short. The
    header is synced before `open` returns, so no record is ever written
    behind one that is not durable. A file with a whole record anywhere
    in it and no header that checks out is refused: either the header in
    front of acknowledged records was damaged, or the file is from before
    logs had one. Starting it over would drop those records. The log's
    simulation flips bits in the header too and fails if the log then
    opens.
  - **A header of a later layout is refused as that**, not as damage, so
    the message says to use a later version. The layout's number is
    believed without the checksum, since a later layout may keep its
    checksum elsewhere; a flipped bit there reads as "later" as well, and
    the file is not opened either way.
  - **The name is not used for anything yet.** It is there so that a
    copy of a log (a backup, a replica) can be told from another log
    that happens to hold as many records. A replica has its primary's
    name, because it starts as a restored backup of it, and a primary
    sends nothing to a store whose log is named otherwise (see
    Replication).
  - **Logs written before this are not opened**, and nothing converts
    them: no version had been released.
- **A record is a commit, a new branch, or a group of commits.** A commit
  holds the branch, the keys it sets or removes, who made it, why, who
  approved it and when. It is one frame, so a commit that touches many keys
  is in the log whole or not at all. A new branch names the branch it
  starts from. The payload starts with a format version (4 since
  commits carry `once`; 3 is still read); a frame whose
  checksum holds but which does not decode, whatever its version, stops the
  log from opening rather than being cut as a torn write, because a torn
  write cannot pass the checksum.
- **Commits acknowledged by one sync share one frame (group commit).**
  Several commits written together are one group record, applied in
  order, so a crash keeps all of them or none. Writing them as separate
  frames with one sync would break the rule above: a power cut could tear
  one frame in the middle and keep the frames after it, and recovery would
  read that as damage to acknowledged data and refuse to open. The
  deterministic simulation finds this at its first seed when the group is
  split into frames. A single commit is still written as a commit record.
- **Opening the log always syncs before returning records.** A process that
  died between writing and syncing leaves bytes the kernel still serves but
  the disk may not hold.
- **The log file is locked by one writer at a time**, so two processes cannot
  interleave records.

- **The log stays binary; `umbrachyx export` writes it out as JSON Lines.**
  One record a line, in log order, so `jq` and `grep` can search the whole
  history: commits with their changes, branches, tables, rejections and
  erasures. A log of JSON itself was not taken: values are any bytes and
  are encrypted, so they would be hex or base64 either way, each write
  would pay for the text, and a line cut short by a crash still needs a
  length and a checksum to tell it from damage. The export opens values
  with the key file; a value whose subject was erased is `null` with
  `"erased": true`. It opens the log like any other command, so it is
  refused while a server holds the log.

### What a durable write costs

Measured with `cargo run --release --example sync_latency` (2,000 writes of
128 bytes per method, one sync per write). These are indicative numbers from
one machine, recorded to compare sync methods, not to state the speed of the
database.

Apple M4 MacBook Air (fanless, 32 GB), macOS 26.6.2, internal SSD with APFS,
on AC power, 2026-11-02:

| Method | p50 (µs) | p99 (µs) | max (µs) |
|---|---|---|---|
| `File::sync_data` (`F_FULLFSYNC`) | 4,015 | 5,387 | 10,667 |
| `File::sync_all` (`F_FULLFSYNC`) | 4,011 | 5,139 | 10,745 |
| plain `fsync(2)` | 25 | 47 | 79 |
| `Log::append` (framing, checksum, `F_FULLFSYNC`) | 4,011 | 5,275 | 10,841 |

GitHub Actions runners, CI run 41407766219, 2026-11-02. The disks are
virtual and shared, so these are reference values only:

| Runner | Method | p50 (µs) | p99 (µs) | max (µs) |
|---|---|---|---|---|
| `ubuntu-latest` | `File::sync_data` (`fdatasync`) | 173 | 410 | 2,352 |
| `ubuntu-latest` | `File::sync_all` (`fsync`) | 180 | 844 | 5,235 |
| `ubuntu-latest` | `Log::append` | 177 | 419 | 6,160 |
| `windows-latest` | `File::sync_data` (`FlushFileBuffers`) | 3,796 | 8,897 | 31,092 |
| `windows-latest` | `File::sync_all` (`FlushFileBuffers`) | 3,916 | 9,107 | 30,876 |
| `windows-latest` | `Log::append` | 3,999 | 10,881 | 133,301 |

A plain `fsync` is about 160 times faster on the MacBook Air because it stops at
the drive's cache; it is not durable across a power cut and is not used. The
log adds nothing measurable on top of the sync itself, so the cost of a
durable write on macOS is the cost of `F_FULLFSYNC`, about 4 ms. Reaching
memory speed for writes will need group commit: one sync for many writes.
- **All disk access goes through one storage boundary**, so deterministic
  simulation tests can replace the disk with one that loses unsynced bytes,
  tears writes, and fails syncs.
- **Opening reads the log a record at a time.** The file is read whole
  and every frame's length and checksum are checked; then each record is
  decoded, applied and let go before the next. Decoded all at once, the
  records of a log take several times its bytes for as long as it is
  replayed: on a laptop a store opened from a 107 MB log held 1,313 MB
  right after opening and now holds 946 MB, and one that keeps current
  values only 668 MB and now 251 MB, in the same time
  ([`bench/results/2026-11-20-laptop-open/`](../bench/results/2026-11-20-laptop-open/)).
  Checking every frame by decoding it first and decoding it again to
  apply it was tried and cost opening 10 to 30% more time.
- **A log that is refused is left as it was found.** A frame written
  whole whose payload does not decode is damage, found when its record
  is reached. A torn tail is cut, and what was read is synced, only once
  every record has decoded and every key the values need is in the key
  file; nothing is appended before that. Before, the tail was cut when
  the file was scanned, ahead of the key check.
## Deterministic simulation

- **The simulator is our own, not madsim or turmoil.** Both replace an
  async runtime and the network; the log is synchronous and has no network,
  so there is nothing for them to replace yet. This follows FoundationDB and
  TigerBeetle: one seeded random source, and a simulated disk behind the same
  storage boundary the real file uses. They will be looked at again when
  replication brings a network.
- **The random source is SplitMix64, written out in the code.** A failing
  seed has to replay the same run for as long as it sits in a bug report; a
  dependency upgrade that changed the stream would break that silently. A
  test pins its first outputs.
- **The simulated disk keeps what is durable apart from what the process
  sees.** Appends and truncates change only what is seen until a sync. A
  process crash keeps what is seen, as the kernel would; a power cut keeps
  what is durable, plus an unfinished write cut at any length with each
  512-byte sector of it kept, zeroed or filled with garbage independently.
  Syncs can fail, dropping the unsynced bytes or leaving them in flight, and
  a bit can flip in data that was already durable.
- **Each seed runs 64 steps** of writes, failed syncs, process crashes,
  power cuts and bit flips. After every restart it checks that every
  acknowledged record came back unchanged; that nothing else did except the
  one record whose sync was interrupted; that damage before the last record
  stops the log from opening, at the right offset; that what open returned
  survives a second power cut; that a log whose sync failed refuses further
  writes; and that the log's length matches its records. CI runs 10,000
  seeds.
- **The harness is checked against deliberately broken logs**: skipping the
  sync in open, not refusing writes after a failed sync, miscounting the
  length, treating interior damage as a torn tail, and ignoring a failed
  sync are each caught within the first seeds.
- **The clock is a boundary like the disk.** The store reads the time
  through a `Clock` trait. The simulated clock mostly moves forward a little
  and sometimes jumps back by up to a second, as a wall clock corrected by
  NTP can. The store never records a time earlier than one it already
  recorded, across commits and restarts.
- **The store has its own run**, on top of the log's: commits of up to six
  keys, including removes, over a small key space so they overwrite each
  other, with failed syncs, process crashes and power cuts. After every
  restart every branch must exist and hold exactly what the acknowledged
  commits wrote to it, an interrupted commit must be there whole or not at
  all, and recorded times must not go back. Branches are made from any
  branch, commits go to any of them, branches are merged into each other,
  and a branch's latest commit is undone, which must give back what the
  branch held before it. A second store follows the first as a replica
  would, asking a few bytes at a time for what comes after the records it
  holds, crashing and losing power on its own: at every ask, also right
  after a sync failed on the first store, it must hold no record the
  first does not, and once it has everything it must hold the same
  branches, values and decisions. Giving a record its number before its
  sync succeeded is caught at the second seed. CI runs 10,000 seeds of
  each, in release mode; the results are the same as in debug mode.
- **Tables that keep no history have a run of their own.** Puts answered
  before they are on disk, commits and puts that wait for it, new
  branches, failed syncs, process crashes and power cuts. At every step a
  read must see every write answered. After every restart the store must
  hold everything answered up to some moment, no earlier than the last
  write that waited for the disk; a write whose sync was interrupted must
  be there whole, with every put answered before it, or not at all; once
  the log has refused a write no put may be answered; and a replica must
  never be handed a put that is not on disk. Leaving the held puts out of
  the frame that carries them is caught at the first seed.
- **The encrypted store has a run of its own**, with a simulated key file
  next to the simulated log: commits to the keys of a few subjects,
  erasures, appends to the key file torn part way, rewrites of it that
  fail with the old or the new file left, erasures whose log sync is
  interrupted, process crashes and power cuts. After every step the store
  must read every acknowledged value, unless its subject was erased since;
  read every value of an erased subject as erased, in its cells and its
  history, on every branch; and open again after every restart. An
  erasure whose sync was interrupted must be there whole or not at all.
  Its first seeds found two faults in the key file, both fixed (see
  [Erasing a subject](#erasing-a-subject)). The keys come from the
  operating system's random source, so the ciphertext differs between
  runs of a seed; nothing the run decides depends on it. A torn append
  leaves a prefix of its entry, or as many bytes of garbage.

## The tree

**The tree is a prolly tree**, as in Dolt and Noms: a B+ tree in which an
entry ends its node when the hash of its key, salted by the level, falls in
one bucket out of 32. Three candidates were written in
`crates/tree-candidates`, each a persistent map with BLAKE3 Merkle hashes,
and measured with the same synthetic data (a game inventory, 24-byte keys
and 32-byte values) by `cargo run --release -p umbrachyx-tree-candidates
--example tree_bench`.

- **Prolly tree.** The shape depends only on which keys are present.
- **B+ tree with Merkle hashes**, path copying, split in half when full. The
  shape depends on the order of inserts.
- **Hash array mapped trie (HAMT) with Merkle hashes**, 16 ways per level,
  as in the Jellyfish Merkle tree. The shape depends only on which keys are
  present, but keys are kept in hash order, not key order.

The `prollytree` crate was looked at and not used: its diff flattens every
child that differs instead of descending into it, so the cost does not stay
with the size of the change, and its default features pull in a git
implementation, an async runtime and a SQL engine.

### Measurements

Apple M4 MacBook Air (fanless, 32 GB), macOS 26.6.2, on AC power,
2026-11-02. A diff is timed against two trees holding the same final data:
"derived" was made from the base by inserts and shares its nodes; "rebuilt"
was built separately, as a replica or a branch built elsewhere would be.
Nodes are those the diff read on both sides; node sizes differ between
structures, so compare node counts down a column, not across rows of
different structures. Each lookup and insert is timed alone, and the clock
ticks about every 41 ns on this machine, so sub-microsecond lookups are
coarse.

| Structure | Records | Heap per record (bytes) | get p50 / p99 (µs) | insert p50 / p99 (µs) | Branch (ns) | Diff of 10 changes, derived: µs (nodes) | Diff of 10 changes, rebuilt: µs (nodes) |
|---|---|---|---|---|---|---|---|
| Prolly tree | 100,000 | 137 | 0.46 / 1.04 | 12.9 / 27.5 | 3 | 6 (46) | 5 (46) |
| Prolly tree | 1,000,000 | 137 | 0.88 / 1.46 | 14.3 / 30.7 | 3 | 7 (61) | 7 (61) |
| Prolly tree | 10,000,000 | 137 | 1.38 / 2.12 | 18.7 / 36.9 | 3 | 10 (70) | 10 (70) |
| B+ tree | 100,000 | 122 | 0.33 / 0.67 | 8.0 / 10.4 | 3 | 5 (40) | 389 (3,276) |
| B+ tree | 1,000,000 | 122 | 0.83 / 1.29 | 8.8 / 12.0 | 3 | 7 (52) | 5,055 (42,370) |
| B+ tree | 10,000,000 | 122 | 1.33 / 2.00 | 12.2 / 15.4 | 3 | 8 (66) | 51,224 (422,310) |
| HAMT | 100,000 | 149 | 0.12 / 0.29 | 5.1 / 8.7 | 3 | 2 (58) | 2 (58) |
| HAMT | 1,000,000 | 152 | 0.38 / 0.79 | 5.7 / 8.5 | 3 | 3 (80) | 3 (80) |
| HAMT | 10,000,000 | 155 | 0.71 / 2.00 | 6.3 / 9.0 | 3 | 3 (98) | 3 (98) |

The same 1,000,000 records with more changes:

| Structure | Changes | Diff, derived: µs (nodes) | Diff, rebuilt: µs (nodes) |
|---|---|---|---|
| Prolly tree | 10 | 8 (64) | 8 (64) |
| Prolly tree | 100 | 63 (421) | 64 (421) |
| Prolly tree | 1,000 | 585 (2,992) | 579 (2,992) |
| Prolly tree | 10,000 | 3,550 (17,193) | 3,497 (17,193) |
| B+ tree | 10 | 7 (58) | 4,899 (40,748) |
| B+ tree | 1,000 | 480 (2,760) | 5,109 (41,422) |
| HAMT | 10 | 3 (80) | 3 (80) |
| HAMT | 1,000 | 483 (4,290) | 391 (4,290) |

### Why the prolly tree

- **A diff costs what the change costs, between any two trees.** With 10
  changes, going from 100,000 to 10,000,000 records (100 times more) adds
  only one level: 46 to 70 nodes read. Going from 10 to 1,000 changes reads
  about 50 times more. This holds for the rebuilt tree too, because two
  trees with the same keys have the same shape. That is what replicas
  comparing root hashes (anti-entropy) and branches merged after being built
  apart need.
- **Keys stay in order.** Ranges such as "every slot of one player" are one
  contiguous walk, which the SQL layer planned on top of the key/value core
  will rely on.
- **Branching is one pointer copy**, about 3 ns, for every candidate.

### Why not the others

- **B+ tree:** a diff between two trees that were not derived from each
  other reads everything. At 10,000,000 records, 10 changes took 51 ms and
  422,310 nodes, a thousand times more than the derived case and growing
  with the data. A replica or a rebuilt branch would pay that on every
  comparison. Its faster inserts do not make up for it.
- **HAMT:** it is the fastest on every row and its diff scales as well as
  the prolly tree's. It was not chosen because keys are scattered by their
  hash: a range of keys would need a second, ordered index, and that index
  would need its own history. If ranges turn out not to matter, this is the
  decision to revisit.

### Costs taken on

- **Inserts are the slowest of the three**, 37 µs at p99 with 10,000,000
  records, because a node is re-hashed and re-cut whole on every change.
  The tree is updated after the log has made a write durable, not on the
  path that acknowledges it, and a durable write already costs about 4 ms
  on this machine.
- **Hashing nodes is most of a write's work**, about 42% of the server's
  time under SETs in a Linux virtual machine. A node's fields are gathered
  into one buffer and hashed with one call, which gives the same hash as
  feeding them one by one: BLAKE3 hashes whole 1 KiB chunks in parallel
  with SIMD only when given them together. That took pipelined SETs from
  about 50,500 to 61,500 a second there
  ([`bench/results/2026-11-09-linux-vm-node-hash/`](../bench/results/2026-11-09-linux-vm-node-hash/)).
  Nodes under 1 KiB still hash one block at a time.
- **A node is hashed only when a diff first needs its hash**, and the hash
  is kept. Most nodes a write makes are replaced by a later write before
  anything compares them, so they are never hashed. In the same virtual
  machine, pipelined SETs went from about 68,000 to 168,000 a second and
  SETs one at a time from about 33,600 to 49,900; memory did not change.
  The cost moves to diffs: the first diff that reaches a tree hashes what
  nobody has hashed yet, and a diff between old commits took 5.4 ms on
  average instead of 4.3 ms on a laptop
  ([`bench/results/2026-11-09-linux-vm-lazy-hash/`](../bench/results/2026-11-09-linux-vm-lazy-hash/)).
  No node is hashed more often than before. If a workload that diffs a lot
  finds the first diff too slow, the hashing can be moved to a background
  thread or back onto writes.
- **Node size is not bounded.** A run of keys with no boundary is
  geometric in length, so nodes of a few hundred entries are rare but
  possible. A hard cap can be added if they show up.
- **The key hash that places boundaries is not keyed**, so keys chosen to
  collide could make nodes large. The database will need a keyed hash
  before it takes keys from untrusted clients.
- **Removing a key that ends a node merges that node with the next one.**
  Every node but the last on its level ends on a key that ends a node on
  its own level and on every level below; removing that key leaves the node
  open, and it is joined to its right neighbour along the seam, level by
  level, then cut again. The tree in the database (`crates/umbrachyx/src/tree`)
  has this; the candidates crate, kept as the record of the comparison, does
  not.

## Capability tokens

**Tokens are biscuits**, checked at the database's boundary before a
request reaches the log or the tree (`crates/umbrachyx/src/capability.rs`,
a prototype).

- **What a token says.** The issuer's block, signed with the database's
  root key, names who holds it, a key prefix, the columns, the operations,
  a purpose, an expiry, and the one branch its writes go to. That branch
  is never `main`: such a token is not issued, and every token also
  refuses writes to `main`. So an agent's writes always land on a branch,
  and the agent cannot choose which. Reads are not tied to the branch.
- **A token may approve, or write, never both.** `approve` lets its
  holder merge a change into `main`, checked for every key the change
  touches against the token's key prefix and purpose. A token is not
  issued with both `write` and `approve`, so nobody passes their own
  change, and an agent's token, which writes, cannot approve at all. A
  token that does not write names no branch.
- **A token's signatures are checked once, when a connection or a session
  is given it; each request is still decided by biscuit.** Checking the
  signatures was most of the 60 to 85 µs a decision took from a token's
  bytes, and a connection decides one for every write: pipelined `SET`s
  from an authenticated connection ran at about 78,000 a second where an
  unauthenticated one ran at 145,000. The verified token is kept and each
  request evaluated against all its blocks, as before, at about 130,000 a
  second. Reading the token's bounds out once and comparing keys ourselves
  would be faster still, and would be an authorization scheme of our own;
  a holder can append any check to a token, and only biscuit reads them
  all.
- **Who holds a token is read from the issuer's block only**, so a holder
  cannot rename themselves or move their branch by appending facts. The
  name is what the database records as the author of their commits.
- **A person makes the root key and issues tokens** with the command-line
  tool (`umbrachyx keygen`, `umbrachyx token issue`). The private key goes
  to a file only its owner can read and is never printed; a key file is
  never overwritten, since every token issued under it would stop
  working. Tokens travel as base64 text on standard input and output, not
  on the command line, where other users of the machine could see them.
- **Narrowing, not widening.** A holder appends a block of checks: a
  shorter key prefix, one column, read only, an earlier expiry. The
  database's allow policy reads only the facts of the issuer's block and the
  request, so facts a holder appends cannot satisfy it; a test appends the
  issuer's own fact names with wider values and is still refused. Asking to
  narrow to something wider adds a check that the original scope still
  fails.
- **Refusals carry one of six reasons:** invalid (not signed by this
  root, or damaged), expired, a write to `main`, out of scope, too costly
  (see the next point), or a check that did not finish. Expiry is
  reported before scope, since renewing is the first thing to do. The caller
  is not told which fact failed, so a refusal does not reveal what the token
  would have allowed. The last two were reported as invalid until a busy
  machine showed why they must not be: a holder told that a good token is
  not valid goes looking for a fault that is not there.
- **What a token may cost is counted when it is read, and time is not
  limited.** Biscuit's defaults allow 1 ms of evaluation, which ordinary
  tokens exceeded on a loaded machine: in a test run with the CPU
  saturated, 6 of 200 runs refused a valid request. The limit was raised
  to 50 ms, and that was still the machine being measured and not the
  token. A check takes about 20 µs, but on a laptop with ten processors
  and 40 threads that never rest, a thread was kept waiting for more than
  50 ms about once in 25,000 checks (2 of 53,399, and 16 of 14,930 with
  200 threads), and each wait refused a valid token as not valid. With no
  limit on time the same load refused none of 155,998 and of 31,894,
  though 7 and 107 of those checks waited longer than 50 ms.
  The time limit did not do what it was kept for either. A holder can
  append a block with biscuit's own tools, and a check that names several
  facts is tried against every combination of them. Biscuit looks at its
  limits between rounds of rules and between checks, not inside one, so a
  token of 1.2 kB with 30 facts and a check joining five of them held a
  thread for 13.8 s and was refused only afterwards.
  So the bound is on the token's shape. When a token is read, each fact
  it carries counts one, and each rule and each check counts the
  combinations of facts it could be tried against, taking every fact of a
  name to match wherever the name is written, for as many rounds as the
  rules could run. A token that counts more than 10,000 is refused as too
  costly before any of it is evaluated. A token as `umbrachyx` issues and
  narrows it counts under 20 plus one for each column. A token near the
  bound took 1.2 to 1.3 ms to check. The count is the same on every
  machine, and it is over the real cost, never under: a cheap token that
  writes the same fact name many times in one check can be refused.
  The limits on facts and iterations stay at biscuit's defaults, and a
  token that reaches one is too costly. Biscuit has no way to leave the
  time limit out, so it is set to a day; should it ever be reached, the
  answer is that the check did not finish and may be sent again, which
  says nothing about the token.
- **Keys are strings for now.** Biscuit can test a string for a prefix but
  not a byte string; the database's keys are bytes, so they will need an
  encoding, such as hex, that keeps prefixes.

### What it costs

On the same MacBook Air, checking one request takes 58 µs at p50 and 107 µs
at p99 for an issued token of 432 bytes, and 85 µs and 103 µs once narrowed
(560 bytes). Most of it is verifying the signatures and evaluating the
Datalog. That is far more than a read from memory, so a token will be
verified once per session and the decision cached per scope, not repeated
for every key. Since then the signatures are checked once per connection, and the
policy is read from its text once per process instead of for every
request: deciding one write from a checked token went from about 32 µs
to about 18.5 µs (`cargo run --release --example authorize_cost`, on the
same laptop). What is left is biscuit building its facts and rules for
each request, mostly allocation; a built authorizer cannot be given a
new request, so each one starts again. On the release machine a
connection that sent a token wrote 32,979 times a second where one
without wrote 84,685, before this change. Caching decisions would need
to know when a token's own checks stop holding, which is biscuit's to
say, so it is not done. Reads are decided without biscuit where the
token is one `issue` and `narrow` made, whose checks are all of shapes
that can be read out of it; writes are still biscuit's ([The
server](#the-server), "Reads over the Redis protocol ask the token
too").
This is a problem to solve, not a reason to leave biscuit:
macaroons, the other well-known scheme that narrows offline, need every
checker to hold the shared secret that mints tokens.

## The store

- **The log is the truth and the tree is rebuilt from it.** A commit is
  applied to the tree only after its record is synced, and opening the
  store replays the log into a new tree. Nothing the tree holds, and
  nothing waiting to enter it, can be missing from the log.
- **A failed commit leaves the tree unchanged**, and the store, like the
  log, refuses further commits until it is reopened.
- **Group commit has no thread of its own: whoever waits for a commit
  writes it, with every commit queued by then.** Commits are queued in the
  order sent. A writer that waits and finds nobody writing takes the queue
  and writes it with one sync, its own commit and everyone else's; the
  others sleep until theirs is answered, and what arrives during that sync
  is the next writer's group. A commit to an unknown branch is refused
  alone, and a commit too large for one record is written alone, so
  neither fails the writers grouped with it.
  - **It replaced a thread that owned the store.** Handing a commit to
    that thread and being woken with the answer cost a lone writer two
    wake-ups, 20 to 40 µs, which was little beside a sync on a growing
    file and a third of everything once the log was reserved. In a Linux
    virtual machine a durable `SET` from one client went from about 10,300
    a second to about 12,100, and from eight clients to about 44,000,
    where Valkey with `appendfsync always` did about 5,500 and 19,000.
  - **The thread also waited up to 50 µs for further commits** when a
    group had several writers, so they would not split into two groups
    taking turns. That wait is gone: with a sync this short it cost more
    than it gathered.
  - **A commit sent and never waited for** is written by the next writer,
    the next question about the history, or the stop.
  - **The one thread the committer keeps writes nothing**: it puts cells
    into the trees ("The cells commits write enter the tree together",
    below). Writing still has no thread of its own.
  - **Where it loses:** with 256 clients the server did about 80,000
    durable `SET`s a second and Valkey about 128,000. Each connection has
    a thread, and 256 of them on two processors spend their time being
    scheduled; that is the server's design, not the commit's.
- **Readers on other threads read a view the committer publishes.** A view
  is each branch's name, the root of its tree and the cells waiting to
  enter it; neither changes once built, so taking one copies a few
  pointers per branch. After writing a group,
  and before answering its writers, the committer swaps the shared view
  for a new one. A reader holds the lock only to copy that pointer, never
  while the committer syncs, and a writer that has been answered reads its
  own write back.
- **Every past state can be read, and no commit keeps a whole tree.**
  Only the head of each branch has one. Every commit keeps the cells it
  wrote and which commit wrote the cells those replaced, which is enough
  to go either way along a line of history:
  - **A past tree** is made when asked for, from the head of its branch by
    putting back what was written since, or from nothing by replaying
    what was written before, whichever is nearer.
  - **A diff between two commits on one line** is read from the cells
    written between them, with no tree. It costs the commits in between.
  - **A key's value at an old commit** is found along the key's own
    chain: each cell names the commit that wrote it, and that commit
    names the one whose cell it replaced. It costs the times the key was
    written since.
  - **A merge** reads what the incoming branch changed and looks each key
    up at the head it merges into, so it does not cost how far that
    branch has moved.

  Earlier forms kept trees. A tree per commit copied the path from the
  root to every key it changed, about 8 KB per one-key commit. One tree
  per 1,024 commits took about 3.2 KB a commit, and most of that was
  still the trees: counted by the allocator over 200,000 one-key commits
  to 1,000,000 keys (`cargo run --release --example memory_cost`), a
  commit left 3,405 bytes held, of which about 635 were the commit and
  its cells. A kept tree holds its own copy of every leaf changed since
  the one before it, and a leaf is 32 entries copied whole for one
  changed key, so spacing alone gave back little: 4,145 bytes a commit
  at every 256, 2,282 at every 8,192. With no kept trees a commit leaves
  619 bytes, and over the Redis protocol a SET takes 620 bytes of
  resident memory where it took about 3,200. A key written only once
  costs 242 bytes.

  Reading the past got faster where a viewer reads it and slower in one
  place, measured on a laptop over 200,000 commits
  ([`bench/results/2026-11-12-laptop-no-kept-trees/`](../bench/results/2026-11-12-laptop-no-kept-trees/)):
  a diff against the fifth commit before went from 5.1 ms to 0.007 ms,
  against the thousandth from 4.9 ms to 0.44 ms, one key's value at an
  old commit from 0.048 ms to 0.002 ms. **The whole state of an old
  commit went from 3.7 ms to 43.5 ms**, and it grows with the history,
  where it used to be bounded by 1,024 commits. The same holds for a
  diff between commits on different branches when neither is a head.
  **Look again if** a command people use reads whole old states often:
  a few trees remembered after they are made would bound it.
- **Where the time goes with 256 clients writing** (profiled; one change
  tried and not taken). In a Linux virtual machine with 2 virtual CPUs,
  256 clients each waiting for its reply get about 90,000 to 98,000 SETs
  a second where Valkey with `appendfsync always` gets 250,000 to
  268,000. The sync is not what holds it back there: the one thread that
  writes takes 77% of the server's processor time, and of that about 35%
  is putting the group's cells into the tree, 20% reading the cell each
  write replaces, 19% freeing the tree nodes the group replaced when the
  view before is dropped, 8% hashing commit ids and 6% encrypting.
  Dropping the replaced view on a thread of its own changed nothing
  (89,000 to 99,000 over three runs, as before): with the benchmark's
  client on the same two processors, work moved to another thread is
  still work on them. It was taken out again. **Try it again** on a
  machine with processors to spare, and look first at the work itself:
  a leaf is copied whole, 32 keys and 32 values each counted up and
  later down, for one changed value. (The work itself has since been
  moved: see "The cells commits write enter the tree together" below.)
- **A leaf shares its keys with the leaf it replaces and holds its
  values in one buffer** (measured; taken for the release machine,
  against what it costs elsewhere). A leaf was a list of keys and
  values, each counted separately: writing one value copied the list,
  counting 64 things up, and dropping the old leaf counted them down. On
  the release machine that counting was half of the writing thread's
  time (29% dropping nodes, 23% cloning entries;
  [`bench/results/2026-11-12-aws-m6id.xlarge-threads/`](../bench/results/2026-11-12-aws-m6id.xlarge-threads/)).
  Now the keys of a leaf are one shared list, with the index built for
  lookups, and the values one run of bytes: a write that changes values
  and no key copies the bytes and counts one thing. Measured in turn
  with the code before it on that machine, three rounds
  ([`bench/results/2026-11-13-aws-m6id.xlarge-ab/`](../bench/results/2026-11-13-aws-m6id.xlarge-ab/)):
  durable writes from 50 clients sending 64 at a time went from 42,762 a
  second to 68,736, from 64 clients from 26,015 to 33,944, from 256 from
  27,009 to 38,948, from one client from 7,468 to 7,949; reads did not
  change. **What it cost:** the tree holds its own copy of each current
  value, where it shared the bytes with the commit that wrote them.
  Counted by the allocator on a laptop
  (`cargo run --release --example memory_cost`), a commit leaves 683
  bytes where it left 619 and a key written once 313 where it took 242;
  the server's resident memory after 3.5 million writes was 4% more on
  the release machine. **It is not faster everywhere.** On a laptop a
  commit in the process went from 3.65 µs to 4.5 µs with 200,000 keys,
  and on a CI runner with AMD processors, measured in turn the same way,
  nothing changed. It was taken because the release machine is the one
  the published table is measured on, and the gain there is large.
  **Look again if** memory per key matters more than writes from many
  clients, or if another common machine shows the laptop's loss over
  the Redis protocol.
- **A child of an internal node is one counted pointer** (measured on
  a laptop; taken). A child held its node and the node's last key, both
  counted: copying an internal node of about 32 children, which a write
  does for each one above the keys it changes, counted 64 things up, and
  dropping the old copy counted them down. Under `SET`s from 128 clients
  that wait for each reply, on an x86 CI runner, dropping internal nodes
  was 4% of the server's processor time and copying them about as much
  more, all on the thread that puts cells into the tree. A parent's key
  index already holds its children's last keys, and lookups route by
  it, so the child keeps only the node; cutting and merging, which need
  a child's last key, go down to its last leaf. Node hashes and the
  tree's shape are what they were. Measured in turn with the code
  before it on an Apple M4 (`cargo run --release --example commit_cost
  -- 1000000 300000 sealed 16 <waiting> <among>`), three rounds each, a
  history commit with groups of 16 went from 3.09–3.64 µs to 2.69–3.01
  with every write an overwrite, from 3.94–4.27 to 3.67–3.69 with new
  keys among them, and with 8,192 cells entering the tree together from
  2.42–2.47 to 2.32–2.33 (overwrites) and from 3.15–3.84 to 3.17–3.38
  (new keys). **Over the Redis protocol on an x86 CI runner it changed
  nothing measurable**: the server and the commit before it, in turn,
  three rounds on an AMD EPYC 7763 with the log on disk, served 8, 64,
  128 and 256 clients that wait for each reply within 2% of each other
  (5% at 8 clients, either way between rounds) and used the same
  processor time. There the tree is not what holds the rate. It is kept
  for the laptop's gain and the smaller nodes. **Look again on the
  release machine** when it next measures a release.
- **The `aes` crate is held at 0.9.2** (measured, taken). From 0.9.3 it
  uses 256- and 512-bit registers wherever the processor has them, and
  copies its fifteen round keys into them at the start of every call.
  That pays for itself over many blocks; a value here is a few bytes,
  one or two blocks, and sealing or opening it makes several calls. On
  the release machine, whose processor has AVX-512, a profile had about
  a sixth of the serving threads' time there while reading. With the
  crate at 0.9.2, measured in turn with 0.9.4 on that machine
  ([`bench/results/2026-11-13-aws-m6id.xlarge-aes/`](../bench/results/2026-11-13-aws-m6id.xlarge-aes/)),
  `GET`s from 50 clients sending 16 at a time went from 647,668 a second
  to 825,423, and writes went up 2 to 6%. 0.9.3 and 0.9.4 change speed
  and size only, by their changelog, and fix nothing about safety; the
  exact version is in `Cargo.toml` so that an update does not bring the
  cost back unseen. **Look again** at every release of the crate: if the
  wide registers become something a caller can decline, or stop costing
  short messages, the hold goes.
- **A lookup in a node compares numbers before it compares keys**
  (measured, taken). The keys of one node are neighbours and start
  alike: with keys like `key:000000123456`, every comparison of a binary
  search read past the same ten bytes or more before it found a
  difference. A node's index now keeps that shared start once and, for
  each key, the eight bytes after it as one number; a lookup finds its
  place among the numbers, 32 of them in four cache lines, and reads a
  key's bytes only where two numbers are equal. With 1,000,000 keys on a
  laptop a read from the tree went from about 590 ns to about 495
  (`cargo run --release --example read_cost`) and a commit from about
  6.2 µs to about 5.7 (`--example commit_cost -- 1000000 400000`).
  **What it costs:** eight bytes a key in every node that has been
  looked up, once: `memory_cost` counts the indexes built during its
  run among what a commit leaves, 723 bytes a commit over 200,000
  commits, 637 over 400,000 and 593 over 800,000. On the release machine, in turn
  with the code before it
  ([`bench/results/2026-11-13-aws-m6id.xlarge-next/`](../bench/results/2026-11-13-aws-m6id.xlarge-next/)),
  durable writes from 64 and from 256 clients went up 7% and 5%, `GET`s
  sent 16 at a time 4%, and resident memory 0.4%; writes sent 64 at a
  time did not change.
- **Reading the replaced cell once instead of twice changed nothing**
  (measured, not taken). A write looked its key up to ask whether it was
  live, which only a removal needs to know, and again for the cell it
  replaces. Skipping the first left a commit at about 6.7 µs with
  1,000,000 keys in a Linux virtual machine, as before: the second
  lookup walks the nodes the first brought into the cache, and the cost
  of the pair was the first. (That lookup is now made for many writes
  at once, in key order, by another thread: see below.)
- **Keeping a group's cells in a hash table, sorted once at the end,
  gave under 2%** (measured, not taken). The cells of a group wait in a
  map ordered by key until the group goes into the tree; a profile in a
  Linux virtual machine had 13% of the writing thread in that map's
  inserts. With a hash table and one sort, writes from 50 clients
  sending 64 at a time were ahead in six of six pairs of runs there, by
  1 to 6% and 1.5% in the middle, and no different on a laptop or from
  256 clients. Too little to tell from the machine's own variation.
  (Cells now wait in a hash map for another reason, across groups: see
  below.)
- **The cells commits write enter the tree together, and a thread kept
  for it puts them in** (measured; taken, with what it costs). A cell
  put into the tree alone pays for a walk down it to find the cell it
  replaces, a second walk to put it in, and a copy of the leaf it lands
  in and of every node above. With a million keys, in a Linux container
  with 2 processors, a one-key commit cost about 4.2 µs of which the
  tree was about 2.9: 1.3 in a build with the tree taken out
  (`cargo run --release --example commit_cost`; that build was not
  kept). Many cells sorted and put in together share those walks
  and copies. So:
  - **Cells wait beside the tree** in a map of their own, the newest of
    each key, and every reader looks there first: a view carries the
    waiting cells with the tree, so a write is still read back the
    moment it is answered. A commit is applied to the tree after its
    record is synced, as before, only later.
  - **A commit keeps which commit wrote the cell it replaced**, not the
    cell. A cell beside the tree names the one before it at once. The
    first cell of a key since the tree's replaced whatever the tree
    holds, and that is looked up when the cells go in, all of them in
    key order, not one walk for each write.
  - **Putting them in changes nothing but the tree it makes**, so the
    store hands the cells over, a thread makes the tree, and the store
    takes it in: whoever writes does not wait. The server keeps one
    thread for this. It is handed cells once 8,192 wait, or once
    nothing more is queued, and then even one: its answer does not
    wait for the tree, and the cell goes in while the next write is on
    its way to the disk. A decision and a stop have every cell put in
    first; a question reads the cells where they are.
  - **Without that thread nothing waits past its record**: the library,
    the command line and the simulation put each record's cells in as
    before, and a log being replayed puts in 65,536 at a time (since
    2026-12-25, up to 1,048,576: "Opening a log puts its cells in once").

  In that container, a server of each build in turn on a fresh log,
  three rounds
  ([`bench/results/2026-12-01-cells-enter-the-tree-together/`](../bench/results/2026-12-01-cells-enter-the-tree-together/)):

  | | before | after |
  |---|---|---|
  | `SET`s sent 64 at a time from 50 clients, a second | 187,564–189,573 | 402,010–409,165 |
  | the wait of one such write in a hundred | 24.8–25.4 ms | 15.5–15.7 ms |
  | durable `SET`s from 256 clients, a second | 111,919–114,811 | 134,228–138,408 |
  | from 64 clients | 97,371–101,163 | 109,830–115,607 |
  | from one client | 11,844–12,470 | 11,905–12,358 |
  | `GET`s sent 16 at a time from 50 clients | 1,128,668–1,138,952 | 1,044,386–1,104,362 |
  | `GET`s from 50 clients | 332,779–338,409 | 332,226–335,570 |
  | resident memory after 3.5 million `SET`s, KiB | 2,229,532–2,230,252 | 2,380,752–2,383,608 |

  On a CI runner with four virtual processors (AMD EPYC 9V45), three
  rounds, durable `SET`s from 8 clients went from 22,873–23,063 a
  second to 31,990–33,069, from 64 clients from 47,037–48,508 to
  59,666–62,054, and sent 64 at a time from 104,493–113,475 to
  218,150–247,249. **A first form had whoever wrote put in up to 64
  cells itself** when nothing was queued, to spare waking the thread:
  there 8 clients got 22,512–23,529 and 64 clients 41,589–47,136,
  less than before the change. The answer waited for the tree, and so
  did the next write. On another runner (AMD EPYC 7763), four rounds
  of the change as it is: one client's durable `SET`s 4,973–5,139
  before and 5,004–5,031 after, `GET`s sent 16 at a time
  829,876–838,574 and 814,001–830,565, no row behind.

  **What it costs:**
  - **32 bytes a cell written.** The name of a commit is 32 bytes where
    the shared cell was a pointer: a one-key commit leaves 755 bytes
    held where it left 723, and a key written once 346 where it took
    314 (`--example memory_cost`, on a laptop). Given back another way
    on 2026-12-02 (see "A commit fits the allocator's 256-byte class").
  - **`GET`s sent 16 at a time after many small writes are 2 to 8%
    fewer** in the container. After the same writes a server restarted
    on its log reads as fast as before, no cell is left beside the
    tree, and a build in which whoever writes puts every cell in itself
    reads nearly as before: it follows from two threads having made
    the leaves. Why that costs a read was not found; one allocator
    arena for every thread did not remove it. Measured again on
    2026-12-02 in a container made afresh, six rounds, the change read
    1.3% fewer on average (1,135,718–1,226,994 a second against
    1,181,335–1,222,494), the ranges overlapping
    ([`bench/results/2026-12-02-gets-after-writes-again/`](../bench/results/2026-12-02-gets-after-writes-again/)).
  - **A listing of keys asked for while writes pour in takes longer**:
    it sorts the cells that wait, thousands of them, for every call.
    With 50 clients sending 64 at a time a `SCAN` took 1.1 to 10.2 ms
    where it took 0.7 to 3.7. A key's history took 2.1 to 26.7 ms
    where it took 1.5 to 17.1, and at rest both cost what they did.
    Putting every cell in before each question was tried first: a
    history then took 24 to 49 ms, and held the writers up for it.
    A first page of `UMBRA.CELLS`, which needs the whole tree and has
    the waiting cells put into a copy of it, took 22.8 to 42.0 ms
    while writes poured in where it took 5.6 to 22.4, and the same at
    rest (timed on 2026-12-02,
    [`bench/results/2026-12-02-whole-tree-questions-while-writing/`](../bench/results/2026-12-02-whole-tree-questions-while-writing/)).
  - **Without the thread a commit costs less**, not more: 3.8–3.9 µs
    where it cost 4.4, since the cell replaced is no longer looked up
    among the commits. A view takes 120 ns to make where it took 85.
  - **One more thread**, woken for every group of writes.

  **Opening a log got faster**, since its cells enter the tree 65,536
  at a time: a log of three million `SET`s opened in 7.7 to 7.9 s where
  it took 14.0, holding 7% more at its peak (2,516,132–2,516,404 KiB
  against 2,342,584–2,352,064).

  The slowest write under that load did not change (118 to 139 ms
  before, 113 to 153 after). Counted on the first form, in five million
  writes the bound on waiting cells, about a million, was never
  reached: the thread came back to find 6,377 waiting at the median and
  14,234 at most. **Look again if** the bound is reached on some
  machine, where writes would wait for the tree as they did; and at
  the 32 bytes, which a commit could spare by numbering commits.
- **A commit fits the allocator's 256-byte class** (2026-12-02). A
  commit kept the cells it wrote in two vectors, 24 bytes each; they
  are one boxed slice now, 16 bytes, and where the latest-value cells
  start, a `u32` that fits in the padding after the ids. That brings a
  commit from 264 bytes to 232, and with the counts `Arc` keeps, from
  280 to 248: jemalloc serves it from its 256-byte class where it took
  one of 320. A server held 8.8% less after three and a half million
  `SET`s, 2,228,812–2,241,616 KiB where it held 2,448,416–2,458,140,
  about as much as before cells entered the tree together
  ([`bench/results/2026-12-02-a-commit-in-fewer-bytes/`](../bench/results/2026-12-02-a-commit-in-fewer-bytes/)).
  A test fails if the commit outgrows the class again.

  **Not taken:** making the 32-byte name of the commit a cell replaced
  smaller. A cell a commit wrote is 80 bytes; packing the field brings
  it to 72, which the allocator still serves from its 80-byte class.
  Numbering commits brings it to 64, but finding a commit by its
  number takes a table of 8 to 16 bytes a commit, about what it saves
  for a commit of one key.
- **A branch named as a commit is found without walking its line**
  (2026-12-02). Naming a commit by its branch, as `UMBRA.DIFF <from>
  bench` does, listed every commit on the branch's line and took the
  first; `bench~n` took the n-th. A question holds the writers, so with
  five million commits on the branch an empty diff took about 4 s and
  every write waited for it. The walk now goes only as far back as the
  name asks, and the whole line is counted only to say how far it goes
  when the name goes past it. Naming a commit by the start of its id
  still looks at every commit, now a digit at a time instead of
  spelling each id out. In a Linux container with 2 processors, that
  empty diff took 23 to 26 ms where it took 3.9 to 4.2 s; asked five
  times while 50 clients sent `SET`s 64 at a time, the slowest write
  was 157 to 164 ms where it was 1.9 to 2.0 s
  ([`bench/results/2026-12-02-whole-tree-questions-while-writing/`](../bench/results/2026-12-02-whole-tree-questions-while-writing/)).
  **Look again if** the start of an id is asked for often on a store of
  millions of commits: an index of ids in order would find it at once,
  for more memory a commit.
- **Each branch keeps what its waiting change is as commits come in**
  (2026-12-02). Listing the changes waiting walked every commit on each
  branch back to `main` to find who wrote them and when the first was
  made, and checking each for conflicts walked it once more; a question
  holds the writers, so on a branch of five million commits every write
  waited over 3 s. Each branch now keeps the first commit's time, the
  authors, and the latest commit it shares with `main`, and a commit
  adds itself. That is kept for the usual shapes only: commits written
  to the branch, `main` taken in at its head, and the branch's head
  merged into `main`. After any other merge, a branch whose line holds
  another branch's commits is walked as before, until `main` takes its
  head in; a test checks over random histories that what is kept is
  what the walk finds. In a Linux container with 2 processors, the
  list took 616 to 684 ms at five million commits where it took 3.2 to
  3.5 s, and asked while writes poured in the slowest write was 374 to
  483 ms where it was 1.2 to 1.4 s
  ([`bench/results/2026-12-02-pending-without-walking-the-line/`](../bench/results/2026-12-02-pending-without-walking-the-line/)).
  Answering the question outside the writers' turn, from a view, was
  not taken: it would stop the stall but not the cost, and the cost
  was the walk. **Look again if** branches made from branches, or
  merged into one another, become usual: they lose what is kept, and
  each list walks them. What is left grows with the keys a change
  touched; how much the list should carry for a change of a million
  keys is still open.
- **A change waiting names a hundred tables at most** (2026-12-07).
  The list of changes named every table a change touched with its count
  of keys. A table is a key's part before the first `/`, so a change of
  a million keys without one named a million tables, 19 MB in one
  answer. It now names the hundred tables with the most keys, in name
  order, and says how many keys the change touches in all and how many
  tables it left out; the diff names the keys. A person deciding reads
  the largest tables first, and a hundred fits a screen. Paging the
  tables was not taken: the list is one answer for every change, and a
  viewer would have to ask again per change. **Look again if** changes
  with more than a hundred tables become usual and people need the
  small ones: an argument for a branch's whole list would do.
- **The thread that writes does less for each write** (2026-12-09;
  measured, taken). With 50 clients sending writes 64 at a time to a
  table that keeps its history, one thread applies every commit, and
  the server answers as many writes a second as that thread gets
  through: in every trial the rate followed its processor time. A
  profile of it in a Linux container with 2 processors showed four
  things done for every write that need not be:
  - **The fingerprint of the key a value is sealed under was worked
    out again for every value**, a BLAKE3 key derivation, to find the
    key's cipher by it. The sealer finds a subject's cipher by the
    subject and keeps the fingerprint beside it; erasing the subject
    drops both. Sealing was 13% of a commit and is under 5% (a profile
    of `commit_cost` on a laptop).
  - **A commit's name was hashed a field at a time**, two dozen calls
    for a write of one key. The fields are gathered and hashed in one
    call, and a commit over 1 KiB is fed as it comes. The bytes hashed
    are the same: a test names commits both ways, since a name that
    changed would leave every log written so far with commits nobody
    can find. 325–330 ns became 285–287 for such a commit on a laptop.
  - **The table of commits hashed each 32-byte name again**, with
    SipHash, twice a commit. A name is a BLAKE3 hash of fields that
    include a time from the store's own clock and the name of the
    commit before, so its bits are even and nobody who sends a commit
    chooses them: the table places a commit by eight bytes of its name.
    **Look again if** commits are ever taken from a sender who also
    sets their time and parent.
  - **Every key written was looked for among the cells handed over to
    the tree thread**, to name the commit that wrote the cell before,
    and nearly always was not among them: 8% of the thread's time.
    Only the cells that wait are asked. The first cell of a key among
    those learns what it replaced when it goes in, as it did already
    when the cell before was in the tree; by then the cells handed
    over are. Asked sooner, the store looks among the cells handed
    over itself. The cell it finds there is the newest of its key in
    that batch, so it is what the asked cell replaced only if an
    earlier commit wrote it, which the commits' depths on the branch
    tell; if not, the asked cell is in that batch itself and replaced
    the tree's.

  In the container, a server of each build in turn on a fresh log,
  three rounds
  ([`bench/results/2026-12-09-less-work-for-the-writing-thread/`](../bench/results/2026-12-09-less-work-for-the-writing-thread/)):

  | | before | after |
  |---|---|---|
  | `SET`s sent 64 at a time from 50 clients, a second | 400,240–423,819 | 470,146–479,846 |
  | the writing thread's processor time over two million of them, ticks | 349–355 | 294–299 |
  | the tree thread's | 414–431 | 378–393 |

  On the laptop itself, whose syncs take more than half of the writing
  thread's time, 203,874–211,730 became 207,297–218,962. On an x86 CI
  runner (AMD EPYC 9V74), each side in turn on the one runner,
  227,998–231,107 became 268,745–273,935 and the writing thread did 17%
  less; a table without history, which names and places every commit
  too, went from 629,921–650,830 to 756,430–774,893. The release
  machines have not measured it.

  **Measured, not taken: larger batches into the tree.** The tree
  thread takes whatever cells wait the moment it has brought a tree,
  7,400 to 7,900 at a time under that load, each nearly always alone in
  its leaf and paying for a copy of it. The 8,192 cells that must wait
  before a hand-over do not decide that: set as high as 524,288, the
  same number entered at a time, since any cell is handed over once
  nothing is queued. Having the thread rest 100 ms first halved its
  processor time (352 ticks to 177) and one second took two thirds off
  (113), but the writing thread's went from 294 to 342 and to 453:
  every write looks its key up among the cells that wait and puts its
  cell there, and the more wait the less of that map is in the
  processor's cache. Writes a second fell from 480,077 to 448,934 and
  to 365,230, and a `SCAN` asked meanwhile took 10.5 ms and 171 ms at
  worst where it took 3.2.

  **Not built: putting cells into the tree on several threads.** The
  tree thread is not what the rate waits for, as the rest shows: with
  half its work gone the rate did not rise. Splitting a batch over
  threads would bring each tree sooner and take no work away, on
  machines where the client, the serving threads and these two already
  fill four processors. **Look again if** the writing thread is made
  cheap enough that cells pile up beside the tree, or its bound of
  about a million waiting cells is reached.
- **A new key costs the tree less** (2026-12-11; measured, taken). Under
  64 clients that each wait for their reply, the tree thread spends
  more processor time than any other thread of the server: 42% of the
  server's samples in a Linux container with 2 processors, against 39%
  for the thread that serves and 19% for the one that writes
  ([`bench/results/2026-12-11-a-new-key-costs-the-tree-less/`](../bench/results/2026-12-11-a-new-key-costs-the-tree-less/)).
  The benchmark draws keys at random from a million after writing
  about 630,000 of them, so three writes in eight make a new key at
  first, and a new key cost about twice what an overwrite does: 62,600
  instructions a commit against 33,000 in the process, cells entering
  the tree eight at a time. Two things were done for a new key that
  need not be:
  - **Every node above the leaf was cut into nodes again, and lost its
    index.** An overwrite keeps the nodes on its way and the index
    lookups search them by, since their keys are what they were. A new
    key was taken to move the places nodes end, so each node above it
    was cut again and the next batch that came that way built its
    index again, the root's for nearly every batch. But a new key
    nearly always lands inside a leaf: unless it is the leaf's new last
    key or ends a node itself, one leaf replaces the leaf and ends
    where it did. A node whose children all end where they did is now
    kept as it is for an overwrite, with its index. The shape is the
    same: the same keys are cut at the same places.
  - **The leaf rebuilt around the key grew into its size**, its keys
    and values moved several times on the way. Its entries are counted
    first and it is given the room at once.

  Instructions a commit in the process, as macOS counts them for
  `commit_cost` with a million keys spread among 1.6 million; a count
  that does not move with what else the laptop is doing:

  | cells enter the tree | before | after |
  |---|---|---|
  | 8 at a time | 62,649 | 41,244 |
  | 64 at a time | 55,175 | 39,323 |
  | 8 at a time, once 512 wait | 50,537 | 39,438 |
  | 8 at a time, every write an overwrite | 32,957 | 32,900 |

  In the container, a server of each build in turn for three rounds,
  the tree thread's processor time over 200,000 writes from 64 clients
  went from 70–80 ticks to 54–56 with the log on the container's disk
  and from 70–71 to 55–56 with it in memory; from 8 clients, from
  95–102 to 71–78 and from 87–91 to 68–70. **From 8 clients the writes
  a second rose**, from 43,946–45,589 to 45,076–46,926 on the disk and
  from 91,659–93,897 to 99,602–107,875 in memory. **From 64 clients
  they did not move beyond what the runs differ by**: 110,132–123,839
  and 120,120–122,624 on the disk, 135,501–147,059 and 131,579–139,082
  in memory, where the rate was the lower one in most rounds of the
  day. One client program fills a processor of the two there, and the
  serving thread looks for work with part of the time the tree thread
  leaves. `GET`s sent 16 at a time stayed where they were
  (1,226,242–1,318,392 and 1,280,410–1,297,017). The release machines,
  where four threads and the client share four processors, have not
  measured it.

  On an x86 CI runner with 4 processors (2026-12-14, three rounds each,
  the log on its disk) the tree thread's time fell as in the container,
  from 212–218 ticks to 159–186 for 8 clients and from 153–160 to
  128–140 for 64, and **the writes a second did not move**: 70,348–73,421
  and 71,480–72,860 from 8 clients, 107,239–111,982 and 96,200–113,572
  from 64. With four processors the tree thread is not what the writes
  wait for; the two serving threads use the most time. The change is
  kept for the processor time it gives back, not for a rate.

  **Measured, not taken: resting after a few cells.** With clients that
  wait for each reply, cells are handed over a group at a time: nothing
  more is queued when a group has been written, and the tree thread is
  woken for each. Having it rest 2 ms after a batch of fewer than 1,024
  cells puts a few groups in together (`rest-trial.patch` in the same
  folder). In the process, cells entering by the hundred instead of by
  the group were worth 19% of a commit's instructions before this
  change (62,649 to 50,537) and 4% after it (41,244 to 39,438): the
  nodes near the root that a larger batch shares are the ones no
  longer rebuilt. In the container, with the log in memory and on top
  of this change, the rest took the whole server from 163–173 ticks to
  145–146 for 64 clients and the rate from 127,714–135,593 to
  140,845–143,062; for 8 clients the server used a fifth less and
  answered fewer, 87,108–94,340 against 100,452–106,045. A change that
  costs the row it does not gain on is not taken without knowing why.
  On the x86 runner the rest made 8 clients 12 to 20% slower with the
  log on the disk, left 64 clients below the build without the change,
  and was 0 to 6% faster with the log in memory. **Look again** with
  the reason 8 clients slow down.

  **Look again if** new keys stay well above overwrites in a profile:
  what is left is the leaf itself, whose 33 key pointers are counted up
  one by one and whose index is built again at the next visit. The
  thread that serves spent two fifths of its samples asking the
  operating system what had arrived, which it does again and again for
  50 µs before it sleeps; that is the next largest cost on this path.
- **Opening a log puts its cells in once** (2026-12-25; measured,
  taken). A log being replayed let 65,536 cells wait beside a tree
  before putting them in. Drawn at random from a million keys, that
  many land in nearly every leaf, so opening a log of five million
  `SET`s over a million keys rebuilt most of the tree 76 times: a time
  profile on a laptop put 32% of opening there. Up to 1,048,576 cells
  now wait. Only the newest cell of each key waits, so a log over fewer
  keys than that puts its cells in once, at the end, and the tree it
  makes is the same: its shape depends only on the keys it holds. On a
  laptop that other work kept busy, four rounds taken in turn with
  `bench/restart.sh`'s history log, opening took 75.5–75.6 billion
  instructions where it took 97.6–98.1 and 33.6–39.7 billion cycles
  where it took 36.3–44.4, and peaked at 3,545–3,546 MB where it peaked
  at 3,708: fewer trees are made and dropped on the way. The time on
  the clock moved with the other work, 10.8–20.1 s against 12.7–20.1,
  and was longer in one round of four. On GitHub's Linux CI (four
  virtual CPUs), five rounds in turn, opening the same log took 12.70–
  13.23 s where it took 15.96–16.54 (median 12.74 against 16.08, −21%,
  every round) and peaked at 3.66 GB where it peaked at 3.81
  ([`bench/results/2026-12-25-open/`](../bench/results/2026-12-25-open/)).
  A test opens one log with from no cells to any number waiting and
  finds every head, cell, history and commit the same. **Look again
  if** a log over many more keys than the bound opens slower than
  this, or the waiting cells take more memory than the trees saved.
- **No hash index of current values beside the tree** (measured, not
  taken). A table that keeps its history answers a `GET` by walking the
  prolly tree; an index of current values would answer it with one
  lookup, as a table declared `latest` already does. The latest table is
  therefore the most such an index could give, and it gives little. In
  the process, with no network and 1,000,000 keys, a read costs about
  560 ns from the tree and 410 ns from the hash table
  (`cargo run --release --example read_cost`, on a laptop); the tree's
  figure was 880 ns before nodes kept their keys in one buffer. Over the
  Redis protocol, in a Linux virtual machine with 500,000 keys and three
  runs each, `GET`s per second from a history table and from a latest
  table were 33,400 to 33,900 against 31,300 to 33,700 from one client,
  272,000 to 316,000 against 244,000 to 305,000 from 50 clients, and
  1.33 million against 1.36 million from 50 clients sending 16 at a
  time: no difference but about 2% in the last. A request costs far more
  in the round trip than in the lookup. The index would also add memory
  per key, which is where the store is furthest behind. **Look again
  if** a profile of `GET` shows the tree walk above a tenth of the
  server's time.
- **A commit is named by a BLAKE3 hash** of its parent, branch, provenance,
  time and edits. The hash of the tree is left out, because each cell in
  the tree names the commit that wrote it.
- **A branch is a name for a commit.** Making one writes a record and copies
  nothing. Commits to a branch are not seen on the branch it came from.
- **Each value is a cell**: the value, or a mark that it was removed, and
  the commit that last changed it. A removal stays in the tree as a mark,
  so "when, and in which commit, did this disappear?" is answered from the
  current state. Removing a key that is not there records nothing.
- **The history of a key follows those marks back.** The cell names the
  commit that last changed it; reading the key in that commit's parent
  gives the change before, and so on. The cost is the number of times the
  key changed, not the number of commits.
- **Diff, merge and undo work on values.** A cell rewritten with the value
  it already had is not a change. Each reads the tree diff, so its cost
  follows the number of changed keys.
- **A merge is three-way.** Changes to different keys combine, the same
  change on both sides is taken once, and different changes to one key are
  conflicts. Conflicts are reported with the base, ours and theirs values,
  and nothing is written; resolving them is left to the caller. A merge
  commit records the head it merged as a second parent.
- **The base of a merge is a shared commit that is not an ancestor of
  another shared commit.** Walking back from one side and taking the first
  shared commit found is wrong once that side has merged the other in: an
  older shared commit can be as near as the right one, and a test caught
  exactly that. With criss-cross merges several can qualify, and the latest
  is taken. Finding it costs the size of the shared history, which is not
  bounded yet.
- **Undoing a commit writes its opposite** to a branch whose history holds
  it: each key it changed goes back to the value before it. If any of
  those keys has changed since, nothing is written and each such key is
  reported as a conflict. This is how one wrongly granted reward is taken
  back without touching anything else.

## The server

- **It speaks the Redis protocol (RESP2) for `GET`, `SET` (alone or with
  `NX`, `XX` or `IFEQ`, and `ONCE`, see [Writes sent
  again](#writes-sent-again-once)) and `PING`.**
  Existing clients work with it, and `valkey-benchmark` can measure it
  and Valkey with the same tool over the same loopback socket, which is
  what makes read latencies comparable.
- **`SCAN`, `TYPE` and `TTL` are answered too, so a viewer can list keys.**
  Database viewers that speak Redis find keys with `SCAN` and open each
  after asking its type and time to live. Every value is a string and
  none expires, so `TYPE` and `TTL` answer as Redis does for such a key.
  They read the latest view, as `GET` does. A `SCAN` cursor counts the
  entries of the branch's tree already walked, because Redis clients
  expect a number; finding where it points reads the entries before it,
  and a key added or removed before it during a walk can make the walk
  return a key twice or miss one, which Redis allows for keys changed
  during a walk.
- **It serves one branch, never main.** Writes from a client are not
  trusted, so they land where a person can review the diff before merging
  it. Each `SET` is one commit, acknowledged once durable. A `SET` to a
  key of a table declared to keep no history is a put instead, checked
  against the token in the same way: it makes no commit and is read on
  every branch ([Tables that keep no
  history](#tables-that-keep-no-history-plain-and-plain-async)).
- **`SET key value IFEQ comparison-value` writes only if the key still
  holds the comparison value**, with the replies Valkey 8.1 gives: `OK`,
  or nil if the key was not set, and with `GET` what the key held
  before, set or not. A key that holds nothing is not set. An agent
  reads a value, works, and writes back; this is how it says "only if
  nobody changed it meanwhile" and learns from the refusal what to start
  again from. Valkey's form was taken because clients already send it.
  - **The comparison is made where writes are applied, not where
    commands are read.** A serving thread that compared against the
    view it reads would let another connection's queued write land
    between its look and its own write. The expected value travels with
    the write to the one thread that writes groups, which reads the key
    as the writes before it leave it, those earlier in the same group
    included, and refuses the write on its own. A refused write adds
    nothing to the log.
  - **On a plain-async table it waits for the disk.** Other `SET`s there
    are answered before they are written, and a power cut may take the
    last of them back. A write that won a comparison is what the other
    writers' refusals rest on: taken back, the key would hold the old
    value again and a second writer would win too. So it is written,
    with the puts answered before it, before it is answered.
  - The other `SET` options are refused, and `GET` without `NX` or
    `IFEQ`.
- **`SET key value NX` writes only if the key holds nothing, and `SET
  key value XX` only if it holds a value**, with Valkey's replies: `OK`,
  or nil if the key was not set. A comparison with a value cannot say
  "nobody has created this yet", because a key that holds nothing equals
  no value; and that is the precondition an agent needs most often, to
  claim a slot or to create a record once.
  - **It is the same precondition as `IFEQ`, with something else
    expected.** What a write expects of a key is a value, nothing, or
    anything. It travels with the write and is checked where `IFEQ` is,
    by the one thread that writes, against the key as the writes before
    it leave it; and it waits for the disk on a plain-async table for
    the same reason. Of the clients that create one key, one is
    answered `OK`.
  - **"Nothing" is what `GET` answers nil for**: a key never written, a
    key removed, and a key whose value was erased with its subject. A
    client that reads nil and then creates the key is not surprised.
    The empty value is a value.
  - **One condition per `SET`.** `NX`, `XX` and `IFEQ` exclude each
    other, and giving two is a syntax error, as in Valkey.
  - **`NX` takes `GET`, `XX` does not yet.** With `GET` the reply is
    what the key held before. After an `NX` or an `IFEQ` that was made,
    the condition itself says what that was: nothing, or the comparison
    value. After an `XX` it is a value the client did not name, and a
    write that was made is answered without what it replaced. Rather
    than read it on the serving thread, where another connection's
    write could land between the look and the write, `XX` with `GET` is
    refused. `GET`, then `SET ... IFEQ`, says the same and is safe.
  - **An option given twice is refused**, `NX NX` included, which
    Valkey accepts. No client depends on it, and one rule for every
    option is simpler to read than Valkey's two.
- **`AUTH <token>` (or `AUTH <user> <token>`, as Redis takes a password)
  names who writes.** Started with the database's public key, the server
  checks a capability token as the MCP session does: its holder becomes
  the author of the connection's writes, and every `SET` is checked
  against the token's branch, keys, columns, purpose and expiry before it
  is sent (`NOPERM` otherwise). A bad token is `WRONGPASS` and leaves the
  connection as it was; one refused as too costly is told so after
  `WRONGPASS`. A check that did not finish is `TRYAGAIN`, since `NOPERM`
  tells a client the same request will be refused again. A connection without `AUTH` writes as
  `unauthenticated`; `serve --require-auth` refuses its writes
  (`NOAUTH`), and its reads too (next).
- **Reads over the Redis protocol ask the token too.** A connection that
  sent `AUTH` is answered what its token may read, decided by the code
  the MCP session's reads go through. A token narrowed for an agent has
  to mean the same over both: until now `AUTH` bound only the writes, so
  the same token, sent to the server's port instead, read every key and
  its history, and the narrowing guarded nothing against whoever held
  it.
  - **One key is refused, a listing leaves out.** `GET`, `TYPE`, `TTL`
    and `UMBRA.HISTORY` of a key the token cannot read are `NOPERM`,
    as a write is, in the same words whether or not the key holds a
    value: the token is asked before the key is looked at. `SCAN` and
    `UMBRA.CELLS` list only keys the token may read. `UMBRA.DIFF` asks
    about each key on both of its sides, as the MCP session's `diff`
    does, and leaves out the others. `UMBRA.LOG` lists the commits that
    changed a key the token may read on that branch, which are the ones
    the history of such a key would show. `UMBRA.TABLES` and
    `omitted_tables` name only tables the token reaches.
    `UMBRA.PENDING` and `UMBRA.DECISIONS` show a token that may approve
    everything, since a person who decides needs the list to decide
    from and reviews a change whole, and any other token only its own
    branch's, as the MCP session's `status` does. A token that allows
    nothing at all, such as an expired one, is refused rather than
    answered an empty list.
  - **A `SET` with a condition is a read too.** Whether `SET key value
    NX`, `XX` or `IFEQ` writes says what the key holds, a guess after
    `IFEQ` is answered right or wrong, and `GET` replies with the value
    outright. A token that writes and does not read, issued so or
    narrowed to writing, learned values that way. A `SET` that carries
    any of them now needs a token that reads the key as well as writes
    it, asked before the key is looked at, and is `NOPERM` otherwise in
    the words a `GET` is, whether or not the key holds a value. A `SET`
    of a key to a value and nothing more needs only to write. The MCP
    session's `only_if` already asked for the read.
  - **A change waiting is counted for a token as far as it reads.**
    Others may write to the branch a token writes to. For a token that
    may not approve, `keys` and `tables` of its branch's change count
    and name only the keys it may read, and `authors` names only its
    own holder; a change none of whose keys it reads is not listed for
    it at all. Counting asks the store for the keys of the change each
    time such a token asks, on the thread that writes commits, which
    costs the size of the change and holds writes back that long: a
    known cost, paid only for tokens that may not approve. Still of the
    whole change, and so shared by whoever
    shares a branch: the reason of its latest commit (`why`), when its
    first and latest commits were made, its head and base, and whether
    it conflicts or `main` moved; and of each decision on the branch,
    who decided and why. Give each agent a branch of its own.
  - **A token kept off a branch is refused there before anything is
    looked at.** A holder can keep a token to some branches with a
    check biscuit allows. A listing of another branch asked the token
    key by key, so it was refused where one of the token's keys lay and
    answered empty where none did, which told the two apart. `SCAN`,
    `UMBRA.CELLS`, `UMBRA.LOG`, `UMBRA.DIFF`, `UMBRA.TABLES` and the
    MCP session's `diff` now ask once, of the branch and no key, and
    refuse the whole request.
  - **What says how much there is leaves the rest out too.** A `SCAN`
    cursor counts only the keys the token is for (under its prefix, in
    its columns), `next` of `UMBRA.CELLS` is a key the token may read,
    and `more` of `UMBRA.DIFF` says another such key follows; a cursor
    that counted every entry would tell a token for one player how many
    keys lie before that player's.
  - **Not hidden from a token that reads anything**: which branches
    there are, with the id and time of each one's latest commit
    (`UMBRA.BRANCHES`; a token reads by branch, and what it reads of
    each is asked key by key); for each commit `UMBRA.LOG` lists, the
    ids of its parent and of a branch merged in, who made it and the
    reason given, which is the reason of the whole commit, other keys
    included; whether a branch has more commits than the page
    `UMBRA.LOG` looked at; whether a name given to `UMBRA.DIFF` or
    `UMBRA.CELLS` is a branch or a commit there is, since an unknown
    one is said to be unknown before anything is left out (a token kept
    off a branch is asked about the branches first, and a commit's id
    stands for every branch, so it is refused the same whether or not
    the commit exists); and how long
    an answer takes. From a token that may approve, nothing of a change
    waiting is hidden, the tables and key counts outside its own prefix
    included. A token to which its holder appended a check of a shape
    `umbrachyx token narrow` does not write is asked that check for
    every key shown, but a `SCAN` cursor still counts the keys under
    its prefix and columns that the check refuses.
  - **How the server is doing is told to a token that may approve.**
    `UMBRA.BACKUP` and `UMBRA.REPLICATION` hold no key or value, but
    they count every record of the store, whoever wrote it. A
    connection that sent `AUTH` is answered them only if its token may
    approve, as a person who looks after the changes holds, and is
    `NOPERM` otherwise. `umbrachyx backup --status` and `umbrachyx
    replication` send no token, so against a server started with
    `--require-auth` they are refused.
  - **Without `AUTH` nothing changes** unless the server was started
    with `--require-auth`: a connection reads everything, which is what
    a viewer on the same machine and the benchmarks do. With
    `--require-auth` its reads are now refused (`NOAUTH`) as its writes
    were, `UMBRA.BACKUP` and `UMBRA.REPLICATION` among them; `PING` and
    `AUTH` are answered. Replicas are fed on their own port, which this
    does not touch.
  - **A read is decided from what the token allows, taken out of it
    once.** Biscuit builds its facts and rules again for each request,
    about 18 µs, and with every read asking it, 50 clients sending 16
    `GET`s at a time got 222,000 a second with `AUTH` where they got
    two million without. What a token as `umbrachyx token issue` and
    `narrow` make it allows to be read is its purpose, the prefixes its
    keys start with, its columns and its earliest expiry. They are read
    out of the token on its first read, and each read after is those
    comparisons, the time against the expiry among them.
  - **The answer has to be biscuit's**, the reason for a refusal
    included, so a token is read this way only when nothing in it could
    make biscuit answer otherwise. Biscuit decides every read of a token
    that holds any of: a check of a shape `issue` and `narrow` do not
    write (one on the branch, one with several conditions, `check
    all`); a rule; a fact in a block its holder appended, since a
    block's checks see its own facts and a check that looks like a
    narrowing may then hold for another reason; a fact in the first
    block that `issue` does not write; a narrowing whose text holds
    `time(` or `branch(`, since the reason for a refusal is told from
    the text of the check that failed; or more than 256 facts. A test
    asks both about 21,420 reads of 17 tokens, issued and narrowed
    every way `narrow` can, and they agree on each; another shows that
    tokens of each kind above are left to biscuit, and that some of
    them are answered as no narrowing would be. Writes and approvals
    are decided by biscuit as before.
  - **The cost**, on a laptop (Apple M4, four threads serving), 50
    clients sending 16 `GET`s at a time over a million keys: with
    `AUTH` 1.54 million a second and without it 1.64 million, the
    medians of 36 rows each on a machine busy enough that single rows
    ran from 0.6 to 2.0 million; before any of this, when a read did
    not ask the token, 1.52 and 1.54 million in the same runs
    ([`bench/results/2026-12-14-reads-ask-the-token/`](../bench/results/2026-12-14-reads-ask-the-token/)).
    A connection without `AUTH` pays a look at whether it holds a
    token. A token left to biscuit pays the 18 µs for each key asked or
    shown, as an authenticated `SET` does for each write. The checks of
    a listing are made on the thread that serves the connection, not
    the one that writes commits, and only for keys the token is for: a
    token for one player does not walk a branch of millions.
  - **A read kept off a branch is refused in its own words.** A holder
    can keep a token to some branches with a check biscuit allows, and
    a read of another, or a diff with a side there, was refused as
    `writes must go to a branch, not main`, the words for a write to
    `main`. It is now `the token does not reach a branch this request
    touches`, over the Redis protocol and in the MCP session; only a
    write to `main` is refused as that.
- **It listens only on 127.0.0.1 unless told otherwise**, because reads
  and writes need a token only with `--require-auth`. `serve
  --bind <address>` listens on another of the machine's addresses, for a
  container (whose own 127.0.0.1 the host cannot reach) and for machines
  on a private network. It is off unless asked for, and the server says
  on starting what it opens: anyone who can reach the port reads every
  value and its history, and nothing on the connection is encrypted.
  Requiring `--require-auth` with it was considered and left out, since
  it would guard the writes and leave the reads as open as before, and
  look safer than it is. (`--require-auth` has guarded the reads too
  since; the connection is still not encrypted.) Until the connection is
  encrypted, the port belongs behind something that decides who reaches
  it: a container's port published to the host's 127.0.0.1, or a
  firewall rule between named machines.
- **The container image listens on all of the container's addresses**,
  the one place `--bind` is on without being asked for. A container's
  127.0.0.1 is its own, so a server bound there could not be reached
  through a published port at all. Who reaches it is decided where the
  port is published, and every example publishes it to the host's
  127.0.0.1. The image runs the server as an ordinary user, keeps the log
  and the keys on one volume, and makes the branch clients write to on
  the first start. A small init process is process 1, because the server
  handles no signals and the kernel gives process 1 no default action for
  them: without it `docker stop` would wait ten seconds and then kill.
  Stopping by signal loses nothing, as every acknowledged write is
  already synced; except that a `plain-async` table loses the writes
  answered since its last sync, at most `--sync-every`, as it would to a
  power cut. Each change builds the image for x86-64 and for ARM
  and tries it (write, kill the container, read the write back from a
  new one on the same volume, [`docker/smoke.sh`](../docker/smoke.sh));
  only a version's tag publishes it, after every other check on that
  commit has passed.
- **Out of memory, the server stops and says so; it does not carry on
  with less.** A failed allocation ends the process with the size it
  could not get. Every acknowledged write is already synced, so the next
  start has all of them, and whoever runs the server sees why it went
  instead of finding it slow or wrong. Everything is held in memory for
  now, so a limit will be reached by writing long enough; what to keep on
  disk instead belongs to the work on retention.
  [`bench/colocated.sh`](../bench/colocated.sh) checks this under a
  memory limit, and the two things a shared machine does to a server:
  that it keeps answering while other programs take the processors, the
  disk, most of the memory and the network, and that killing it mid-write
  under that load loses nothing acknowledged. It runs with each release
  measurement; no result from the release machine is published yet.
- **A few threads serve all the connections, each waiting on many sockets
  at once; no async runtime.** A thread asks the operating system which of
  its sockets have something to read, reads each and carries out the
  commands, queueing the `SET`s, and sends the replies that are ready.
  There is a thread for every two processors, one at least and four at
  most (`Server::threads`, `serve --threads`), and a new connection goes
  to the next in turn. At most 1,024 connections unless `serve
  --max-connections` says otherwise; one past the limit is told so and
  closed. Idle connections are not timed out yet.
  - **Half the processors, and a thread stays awake 50 µs before it
    sleeps** (measured on the release machine, 4 virtual CPUs that are 2
    cores,
    [`bench/results/2026-11-13-aws-m6id.xlarge-ab/`](../bench/results/2026-11-13-aws-m6id.xlarge-ab/)).
    It used to be a thread a processor, up to four, each asleep the
    moment it had nothing to do. With four, 50 clients got about 101,000
    `GET`s a second and the server made 260,000 context switches in five
    seconds; with two, about 145,000; Valkey, on one thread, about
    160,000. The thread that writes and the clients need processors too.
    Staying awake is about the wake-up: a client that waits for each
    reply sends its next request tens of microseconds after getting one,
    and waking a sleeping thread costs about as much again. Looking for
    50 µs before sleeping took one client from about 37,000 `GET`s a
    second to about 55,000, and 50 clients on two threads from 145,000
    to 163,000. 20 µs gave the same; 200 µs gave no more and took a
    third of one client's durable writes, the writing thread's processor
    being spent on looking. **What it cost:** `GET`s sent 16 at a time
    fell about a tenth, the slowest percent with 5,000 and 10,000
    connections rose from 31 and 74 ms to 52 and 120 ms (Valkey: 76 and
    142), and about one run in five of the 50-client row gives 110,000
    to 145,000 instead of 160,000. That is where the benchmark's client
    runs: held to the core the serving threads are not on, every run
    gave 160,000 or more, and held to their core, every run about
    112,000
    ([`bench/results/2026-11-13-aws-m6id.xlarge-next/`](../bench/results/2026-11-13-aws-m6id.xlarge-next/)). A machine
    with two processors now has one serving thread. **With one processor
    a thread does not stay awake:** looking holds the only processor the
    client could send its next request on. Pinned to one processor in a
    Linux virtual machine, one client got about 90,000 `GET`s a second
    from a thread that looked first and 130,000 or more from one that
    slept at once; with two processors, about 85,000 against 53,000 the
    other way. **Look again** at
    the count on machines whose processors are whole cores.
  - **A thread with 32 or more connections waiting for their `SET`s to
    be written sleeps at once.** What those connections wait for comes
    from the thread that writes, which wakes the serving thread when it
    is there; looking meanwhile only takes processors from it and from
    the thread that fills the tree. Measured on 4-processor x86 runners
    of the public CI, log on their disk, against the server as it was
    and Valkey 9.1.3 with `appendfsync always`
    ([`bench/results/2026-12-15-serving-threads-sleep-while-the-disk-works/`](../bench/results/2026-12-15-serving-threads-sleep-while-the-disk-works/)):
    the server looked for work 27 to 83 times a `SET` and used 21 to
    42 µs of processor time for one, where Valkey used 6 to 13. From 32
    connections waiting, the rates from 8 to 32 clients were where they
    were, 64 and 128 clients were served 4 to 13% faster on the runner
    whose rounds agreed, and from 128 clients the server used 12 to 25%
    less processor time on all three. Sleeping from 1 lost about a
    third of the rate from 8 clients, and from 8 a tenth from 64.
    Putting more `SET`s behind each sync instead, by having the writing
    thread wait 100 or 300 µs before it writes, did not raise the rates
    from 64 and 128 clients and halved or more the rate from 8. Valkey
    still answered 128 clients about 15% faster there. The count is
    per thread and was measured with two; **look again** on the release
    machine and where a thread serves many fewer or many more
    connections.
  - **The thread that writes wakes the serving threads after each group
    it writes, and only those with `SET`s out.** It wrote every group
    queued before it woke them, so a group already on disk had its
    replies held until the groups queued behind it were synced too, and
    the serving threads, asleep with those replies, sent nothing while
    the disk worked. Now one group's replies go out while the next is
    written. If another thread wrote the queue first, for a question it
    asked, the writing thread still wakes them once. Measured on
    4-processor x86 runners of the public CI as above, the commit before
    against this one
    ([`bench/results/2026-12-17-wake-after-each-group/`](../bench/results/2026-12-17-wake-after-each-group/)):
    16 to 256 clients were served 24 to 38% faster on the runner whose
    rounds agreed, 64 clients faster than Valkey and 128 and 256 at 97%
    and 91% of it, and the server switched contexts about a third as
    often from 128 clients. Waking only the threads with `SET`s out
    changed nothing measurable on its own; it is kept so that waking
    after every group does not wake a thread with nothing to send.
  - **A group is not put in the tree while the next one is synced**
    (tried, not taken). The thread that writes could answer group N
    while another thread synced group N+1, falling back to the present
    order whenever N+1 needs N's result to be decided (a conditional
    write, a write with `once`, a `plain-async` put). On a 4-processor
    x86 runner, old and new in turn, clients that wait for their answer
    lost 4 to 11% and their median wait grew; writes sent 64 at a time
    gained 1.2%. A waiting client is as fast as one write's path, which
    the sync bounds; the overlap made N's answer also wait for N+1 to be
    written and for a hand-off, and split the clients into smaller
    groups with more syncs
    ([`bench/results/2026-12-22-apply-beside-sync/`](../bench/results/2026-12-22-apply-beside-sync/)).
  - **A serving thread seals the values of the commits it sends**
    (measured, taken). Sent 64 at a time, the thread that writes is the
    one that waits for no other, so what it does for each `SET` caps the
    rate once the disk is fast. Sealing was part of it; a serving thread
    now seals as it does for `plain-async` puts, once the store has
    sealed for the subject, and only the store makes keys. Cells cannot
    move with it: a cell begins with its commit's name, which needs the
    commit before it on the branch. The thread that writes checks that
    each such value is sealed under the key its subject has now, and
    refuses the commit, writing nothing, if that key was erased since
    the value was sealed: written as it was, it would be answered as made
    and read as erased. Naming a commit was also made cheaper with the
    same bytes hashed (the hasher for a large commit is boxed instead of
    moved with every name, and fixed-size fields are copied as arrays).
    The server sends such a `SET` again once, unsealed, so a client
    never sees that refusal. On a 4-processor x86 CI runner, old and new
    in turn over five rounds, `SET`s sent 64 at a time by 50 clients went
    from 429,369 to 468,713 a second (+9.2%, every round); clients that
    wait for each answer lost 3.9% from 8, 0.2% from 64 and 2.0% from
    256 (better in 2, 3 and 1 rounds of 5), and a `GET` beside 50
    writers gained 2.1%. With the resend and the ring's check in, a
    second run on another runner went from 280,820 to 314,021 (+11.8%,
    every round), clients that wait moving between −0.1% and +4.4%
    (`bench/results/2026-12-24-writer-cpu/`). On a laptop the thread that writes took about
    11% less time for each `SET` sent 64 at a time. Not taken: handing each commit written back to the
    thread that sent it, to be freed there, changed nothing beyond the
    noise; what the thread that writes allocated was then freed
    elsewhere instead
    ([`bench/results/2026-12-24-writer-cpu/`](../bench/results/2026-12-24-writer-cpu/)).
  - **It replaced a thread per connection**, which was the simplest
    design and added no dependency, and which was woken for every request
    and put back to sleep after it. In a two-processor Linux virtual
    machine, `GET`s from 50 and from 256 clients went from about 220,000
    and 200,000 a second to about 320,000 and 300,000, where Valkey did
    326,000 and 305,000; durable `SET`s from 256 clients from about 78,000
    to about 120,000, where Valkey did 128,000. It also ends the thread
    limit that kept macOS from serving 10,000 connections.
  - **A serving thread never waits for a sync; one more thread does.** It
    writes the `SET`s every serving thread queued, as one group with one
    sync, and wakes them to send those replies. The first version had each
    serving thread wait for its own `SET`s, which saved handing them over
    and made every other connection on that thread wait for the sync too:
    a `GET` while 50 clients wrote, the row this server is built for, went
    from a slowest percent of 0.04 ms to 19 ms on the laptop. A test now
    holds a sync for 400 ms on a server with one serving thread and expects
    another connection's `GET` answered long before. With the writing
    thread, in the virtual machine: that `GET` at a median of 0.006 ms and
    a slowest percent of 0.047 ms, where Valkey's are 0.5 ms and 4.2 ms.
    The hand-over costs a lone writer about 20 µs: a durable `SET` from one
    client runs at about 9,800 a second over the server, not the 12,100 of
    a writer that writes for itself, and Valkey's at about 5,200.
  - **A connection's own commands stay in order.** One that is not a `SET`
    is not carried out until the `SET`s before it are answered, so it reads
    what they wrote; the `SET`s after a `SET` are queued without waiting.
  - **What it cost:** a `GET` from one client went from about 32,000 a
    second to about 28,600, the same as Valkey's 28,700. A thread that
    blocks on its one socket is woken straight into the read; a thread
    waiting on many asks which first. Keeping a thread spinning for the
    next request would win that back and would burn a processor on a
    quiet server, so it is not done.
  - **Reads are answered on every serving thread at once**, from the view;
    only writes take turns. That is where more processors than these
    measurements had should show.
  - **A connection whose client does not take its replies is not read
    from until it does**, so what waits for it stays under about 1 MiB,
    and a client that sends without pause gives the others their turn
    after each 1 MiB read.
- **Every length a client sends is checked before anything is allocated
  for it**: at most 1,024 arguments, and at most 1 MiB for all the
  arguments of one command together. That bounds what a connection
  buffers, about 1 GiB over 1,024 connections, and keeps every `SET` well
  inside one log record. Nothing of a command is copied until all of it
  has arrived, so a command sent in many pieces costs its length once.
  Replies are sent whenever 1 MiB of them is waiting. A malformed request
  is answered with an error and the connection is closed, because where
  the next request starts is no longer known.
- **Commands sent together are answered together, in order.** The `SET`s
  among them are sent to the committer without waiting, so they share
  syncs the way writes from different connections do. Any other command
  first waits until the `SET`s before it are durable, so a `GET` reads what
  the same client set just before it, and replies stay in order.
- **History is read over the same server, with commands named `UMBRA.`**
  (`BRANCHES`, `TABLES`, `CELLS`, `HISTORY`, `LOG` and `DIFF`), each answered with
  one JSON string written as the MCP tools write it. A person's tool, such
  as a database viewer, needs the history while the server runs, and the
  server's process is the only one that may open the log: a second process
  opening it would be a second writer, and opening a log repairs a torn
  end, which is a write. The commands read any branch, main included,
  since a branch is reviewed against main, and `BRANCHES` names the branch
  the server writes to. They write nothing. Like `GET`,
  they are guarded only by where the server listens (this machine,
  unless `--bind` says otherwise), so anyone who can
  reach the port also sees who changed what and why; values of erased
  subjects stay unreadable here as everywhere.
- **The store answers them in a writer's turn, between groups of
  commits.** A view holds each branch's tree but not the commits, and
  copying every commit into every view would cost each write group the
  whole history. A question takes the turn to write and writes the queue
  first, so it sees every commit sent before it, and waits behind a sync. That
  is fine for a person reading, and why `GET` still reads from a view.
- **Cells, changes and commits come a page at a time, 1,000 at most.**
  Commits wait while a question is answered, so no question may walk a
  whole branch or a whole history. A page of cells names the key to go on
  from, and the next page starts with one walk down the tree to it. A key's
  history and a branch's log give their newest page and say whether older
  entries were left out. A diff gives its first page of keys and says
  whether more differ; it is still worked out whole, which costs the
  number of changes, not the size of the branches.

## The MCP session

- **One agent, one token, over standard input and output.** The agent's
  host starts `umbrachyx mcp --public-key K --token-file F` and exchanges
  JSON-RPC messages with it, one per line. The token is read once, at the
  start; a token not signed by the database's root key does not start a
  session. Nothing listens on the network.
- **Who the agent is and where it writes come from the token**, never from
  its requests: the token's holder is the author of every commit, and its
  branch is the only one written to. The agent is not asked for a
  purpose; the token's purpose is the one checked.
- **Every tool call is checked against the token for every key**, before
  anything is read or written. A check costs about 60 µs, which is small
  next to an agent's own round trip, so decisions are not cached yet.
- **The column is the last part of a key**, as in `player/42/gems`, since
  tokens name columns and the store holds keys.
- **Refusals are tool results, not protocol errors**, so the agent reads
  the reason: `refused:` followed by one of the six reasons a token gives.
  A diff leaves out the keys the token cannot read instead of refusing,
  so an agent sees its own part of a wider change; a token that allows
  nothing at all, such as an expired one, is refused.
- **`history` and `diff` answer a page at a time**, because an agent
  pays for everything it reads with context: 50 rows unless the call
  gives `limit`, 200 at most, and a page ends once it reaches about
  64 KiB, since a count of rows bounds nothing when values are long. A
  page says whether more remain (`more`) and what to send back as
  `after` to go on (`next`), the names the server's `UMBRA.CELLS` uses.
  It does not say how many remain: for a history that is a walk of all
  of it, and for a diff a question to the token for every key, where a
  count without the question would tell the agent how many keys it
  cannot read have changed.
- **`next` names commits, not a position, and allows nothing.** A
  history goes on after the commit that made the last change shown; a
  diff carries the two commits its first page compared and the last key
  shown. Commits are only ever added, so neither moves under writes. An
  offset was not taken: a change written between two pages would shift
  every row after it. Nor is the cursor signed or remembered by the
  session: the token is asked again on every page, and the store checks
  that the commits a cursor names are ones the call's own arguments lead
  back to, by walking the key's changes from the branch's newest for a
  history, and the line of first parents from what `from` and `to` name
  now for a diff. A cursor made up to name another branch's commits is
  refused, so a token narrowed to one branch reads no other through it.
  The walk makes a later page of a long history slower than the first
  (6 to 39 ms 100,000 changes back, on a busy laptop), and a diff is
  worked out again for each page (about 30 ms for 100,000 keys); keeping
  either between calls would be state that must be dropped on every
  write, and was left out until an agent is seen to need it.
- **Reads go to the agent's own branch once it exists**, otherwise to
  `main`, unless the call names another branch.
- **One tool writes: `commit`.** It takes the values to set, the keys to
  remove and a reason, and no branch: the commit goes to the token's
  branch, made from `main` the first time, with the token's holder as
  author. An argument it does not know, such as a branch, is refused
  rather than ignored. Every key is checked before anything is written,
  so a commit with one key outside the token writes nothing, not even the
  branch. A reason is required, since it is the history's answer to
  "why". Merging into `main` is not a tool: a person reviews the branch
  and merges it with the command-line tool, naming who approved it.
- **A second tool, `put`, writes tables declared to keep no history**,
  and only those. It takes the values to set and the keys to remove, no
  branch and no reason, since nothing would keep one. Every key is
  checked against the token first, so one key outside it, or one in a
  table that keeps its history, writes nothing. A `commit` to such a
  table is refused before the agent's branch is made. Why an agent is
  allowed this write at all is under [Tables that keep no
  history](#tables-that-keep-no-history-plain-and-plain-async).
- **Both take `only_if`, a key and the value it must still hold.** It
  is the MCP form of `SET ... IFEQ`: an agent reads, works, and writes
  back only if nobody changed the key meanwhile. The store compares as
  it applies the write, the way it does for the Redis server, and a
  refusal adds nothing to the log.
  - **A commit is compared with the agent's branch, where it goes**, and
    with `main` before the agent's first commit, since `main` is what
    the branch will start from. That first comparison is made before
    the branch is, so a refusal leaves no empty branch behind; the
    session is the log's only writer, so nothing changes between that
    look and the commit.
  - **The key compared must be one the token may read.** Whether the
    write was made says whether the key held the value, and the refusal
    says what it holds instead: both are reads. A key outside the
    token, or a token that may write and not read, is refused as `get`
    refuses it, before anything is compared, so the answer is the same
    for a right guess and a wrong one. Showing the refusal without the
    value was considered and left out: the yes or no alone lets values
    be guessed one at a time.
  - **The refusal is a sentence that starts with "nothing was
    written"**, names the key and the branch it was read on, and gives
    the value as `get` would. An agent reads the result as text, and
    the first words are what it most needs to know.
  - **A key that holds nothing matches no value**, as with `IFEQ`.
    "Only if the key does not exist" is said another way, below.
- **`only_if` with `"absent": true` in place of a value writes only if
  the key holds nothing.** It is the MCP form of `SET ... NX`: claim a
  slot, create a record once. It looks where a value would be compared
  (the agent's branch, `main` before its first commit, a table without
  history for a put), and is refused the same way, with what the key
  holds.
  - **A field of its own, not a null value.** `{"key": K, "value":
    null}` was the other candidate. A null is what a client sends for a
    value it failed to fill in, and read as "absent" it would turn that
    mistake into a write that overwrites nothing but creates a key
    nobody meant to create. So null is refused, with the form to send
    instead, and `absent` says in a word what is asked.
  - **`value` and `absent` exclude each other, and `absent` is only
    ever `true`.** Both together ask for a key that holds a value and
    holds none. `"absent": false` would have to mean "holds any value",
    which no tool needs yet, so it is refused, not guessed at.
  - **Whether a key exists is a read.** The token must be allowed to
    read the key, as for a value: otherwise the yes or no of the write
    would say which keys outside the token exist. The call is refused
    before the key is looked at, the same whether or not it holds a
    value.
- **An agent reads what became of its change with `status`.** It moves
  on while a change waits, so it has to be able to come back and ask. The
  answer is for the token's branch only and the tool takes no argument,
  not even a branch, so it cannot be pointed at another agent's change.
  It gives the change waiting (its head, its reason, how many keys, and
  whether merging would conflict) and up to twenty decisions made on the
  branch, newest first: approved or rejected, by whom, why, when, and the
  merge commit of an approval. It names no key and shows no value. The
  reason and who decided were already in the log, written by
  `UMBRA.APPROVE`, `UMBRA.REJECT` and an approved merge; nothing new is
  recorded. A token narrowed to fewer keys still reads the status of its
  branch, since the branch is what the issuer signed; an expired token is
  refused.
- **An agent asks what its token allows with `permissions`**, instead of
  finding out by being refused. The answer is read from the token through
  biscuit's own types: the facts the issuer signed (holder, branch,
  purpose, operations, key prefix, columns) and the checks of every
  block, which give the expiry and what each holder narrowed away. Only
  the shapes of check that `token issue` and `token narrow` write are put
  into words. Any other check, which a holder can append with biscuit's
  tools, is counted in `other_checks` rather than guessed at, so the
  answer never claims to be all that limits the token. This describes a
  token; it does not decide anything. Every request is still decided by
  biscuit's authorizer, and where the two could differ the description
  errs towards saying less. All of it is in the token, which its holder
  can read anyway, so an expired token is answered too: that it expired
  is what the agent needs to learn. The one thing taken from the store is
  the list of declared tables with how each is written (`commit` or
  `put`), and a table is named only when the authorizer allows the token
  a read or a write of some key of it.
- **A message is at most 1 MiB**, as a command to the Redis server is. A
  longer line is answered with an error and skipped without being held
  whole, and the session goes on.
- **What a hijacked agent cannot do is tested and published** in
  [`agents.md`](agents.md), with the test for each attack.
- **Erased values are marked, and erasing is not a tool.** `get`,
  `history` and `diff` return an erased value as `null` with
  `"erased": true`. Destroying a subject's key is a person's decision,
  made with the command-line tool. The Redis server answers an erased
  value as nil, since its protocol has nothing else to say.
- **The session opens the log itself**, and the log takes one writer at a
  time, so one agent works on a database file at a time for now. Serving
  several agents at once would go through the committer, as the Redis
  server does.

## Writes sent again (`once`)

- **The same write sent twice counts once, if the writer names it.** An
  agent whose write timed out cannot tell whether it was made, and sends
  it again; without help the store writes it twice. The MCP `commit`
  tool takes an optional `once`, and `SET` takes `ONCE id`: a name the
  writer chooses per write, a UUID say, 1 to 128 visible ASCII
  characters. If the same writer (the `who` its token gives) sent a
  commit under that name before, nothing is written and the first
  commit's id is the answer, the MCP tool adding `already_written`.
- **The same name with another write is refused**, with "`once` was
  already used for a different write", and nothing is written. Branch,
  reason and edits are compared, as a hash of them kept beside the
  index; either answer would be wrong for one of the two writes, and a
  writer that reuses a name has a bug worth hearing about.
- **Asked before anything else of the write**, its precondition too: a
  resend of `SET ... NX` or of a commit with `only_if` that was made is
  answered with its commit although the key now holds what the first
  send wrote. A resend inside the same group as the first send is found
  too, and answered with the same commit.
- **A resend waits for a replica as a write does.** On a store that
  answers writes only once a replica holds them, a resend writes no
  record, yet its answer says the write is safe: it is answered only
  once a replica holds the log as far as it goes, and with
  `NOTREPLICATED` if none does in time. Without this, a write answered
  `NOTREPLICATED` before a restart (after which the store knows of no
  replica holding anything) would be answered `OK` when sent again.
- **The name is in the log with the commit; the index is made from the
  log.** Every commit record ends with an optional `once`, and the index
  from writer and name to commit is rebuilt whenever the log is
  replayed: after a restart, on a replica, from a backup, after a
  compaction (which keeps every commit as it was). The hash of what was
  asked is not written: it is made again from the commit as the log
  holds it, its values sealed if the store encrypts them, so nothing in
  the log can be compared with a guessed value after the subject is
  erased. A resend of a write whose subject was erased in between is
  refused as another write, since its value now seals under a new key.
  Keys are made for every write of a group before any is looked at, so
  such a resend still makes the subject a new key, though nothing is
  written under it.
  The name is not part of the commit's id.
  - **The log's format version went from 3 to 4.** Version 3 frames are
    still read, their commits without a name. Every record this version
    writes is version 4, so a log written by it cannot be opened by an
    earlier version, and a replica must run this version or a later
    one before its primary does.
  - **It costs a byte per commit in the log**, and per name kept, the
    writer, the name, an id and a hash in memory. A store that holds
    current values only keeps no index: it writes nothing of its own.
- **Puts take no name, for now.** Tables declared `plain` or
  `plain-async` keep no record of who wrote what, and a put sent twice
  leaves its key holding the same value; the MCP `put` tool takes no
  `once`, and `SET ... ONCE` to such a table is refused.
- Not taken:
  - **Finding a resend by its content**, a commit with the same writer,
    branch, reason and edits as a recent one. It cannot tell a resend
    from a second write the writer meant (two equal refunds), and
    "recent" would be one more guess about time.
  - **An index kept in memory only**, filled as writes come in. It is
    empty right after a restart, which is when resends come: the server
    that died before answering is the reason the writer sends again.

## Reads are recorded

An agent that reads more than its task needs leaks it, and nothing so far
said what it read: commits record who wrote, never who looked. Now every
read made under a capability token is a record in the log, as a write
is.

- **What is recorded: who, when, where, how, and which key; never the
  value.** The token's holder (as the token names it, never anything the
  client sends), the time in microseconds, the branch read, or for a
  diff its two revisions, each a field of its own (a branch's name may
  hold `..`), the command or tool, and the key. A listing records what
  it asked (a `SCAN` pattern, where a walk of cells began, nothing for a
  diff or a log) and how many keys or rows it returned, not the keys: a
  page of a thousand cells would be a thousand records. **A read the
  token refused is recorded too, marked refused, with the key asked
  for**: nothing was read, and an agent probing outside its token leaves
  a trace of every probe. The caller is told the same words as before,
  whether or not the refusal could be recorded.
- **Only reads under a token.** An MCP session always holds one; a Redis
  connection holds one once it sent `AUTH`. A connection without `AUTH`
  has no holder to record, and its `GET` only asks whether the session
  holds a token. **Every command and tool that reads is recorded, so a
  read under a token is never answered unrecorded.** Over Redis: `GET`,
  `TYPE`, `TTL`, a `SET` whose condition (`NX`, `XX`, `IFEQ`, `GET`)
  reads the key, `SCAN`, `UMBRA.BRANCHES`, `UMBRA.TABLES`,
  `UMBRA.CELLS`, `UMBRA.HISTORY`, `UMBRA.LOG`, `UMBRA.DIFF`,
  `UMBRA.PENDING`, `UMBRA.DECISIONS`, `UMBRA.BACKUP`,
  `UMBRA.REPLICATION`, `UMBRA.READS` (as `UMBRA.READS KEY` or
  `UMBRA.READS HOLDER`), and an `UMBRA.APPROVE` refused for keys in
  conflict, which names them. Over MCP: `get`, `history`, `diff`, the
  `only_if` of `commit` and `put`, `status`, `permissions` and `reads`
  (as `reads key` or `reads holder`). A test sends each under a token
  and finds one record for each, and the MCP one fails for a tool listed
  and not called.
- **A read is answered without waiting for its record.** The record is
  noted (copied into a buffer no sync holds) before the answer goes out,
  and written in the frame of the next record written for a commit or a
  put, so one sync makes both durable and a crash keeps both or neither.
  When nothing is written, the server's thread that writes syncs them
  alone once the oldest of them has waited `READS_SYNC_WITHIN`, 100 ms
  (while writes come, each carries them, and none waits that long); the
  MCP session syncs them after each reply is sent. **A crash can lose
  the reads of the last 100 ms that no write carried, and nothing else**:
  never a write, and never a read whose record was synced. A read whose
  record cannot be kept is refused instead of answered unrecorded: the
  log takes no more records; 16 MiB of reads wait for it, beside the
  store and in it counted together; or its own record would pass
  `MAX_READ_LEN`, 64 KiB ("the read was not answered: its record would
  be more than 65536 bytes"), which a key or a name that long would.
  A record the log refuses leaves the reads it carried held again, as
  answered and not on disk. When a group written on any thread leaves
  reads waiting in the store, because it wrote no record, the thread
  that keeps their time is told, so the 100 ms holds whoever wrote.
- **A new kind of record, the format version unchanged.** Reads alone
  are kind 9; reads with the record written with them, kind 10, the
  reads first. No layout of a record that existed changes, and a log
  without reads is written byte for byte as before, so logs written
  before open as they did. A log that holds reads cannot be opened by an
  earlier version, which reports the frame as damage and refuses to open
  rather than drop it: **upgrade replicas before their primary**, since
  a primary's reads reach its replicas as any record does.
- **A run of reads names its holder, branch and operation once.** Reads
  come in runs from one connection, so a read names those three only
  when they differ from the read before it in the same batch, and
  otherwise holds a tag, its time, its key and its count: a `GET` of a
  16-byte key is 30 bytes in the log where it was 66 when every read
  named all three. Each batch starts a run, so a record's reads read on
  their own. A run also names, for a diff, its second revision apart
  from its first, so a branch whose name holds `..` reads the same; a
  read the token refused is marked so. A record of reads with a record
  whose own kind is reads with a record is refused as damage before it
  is followed, so a frame of them nested deep cannot take the stack.
- **Asking who read what**: `UMBRA.READS KEY <key> | HOLDER <holder>
  [SINCE <time_us>] [AFTER <n>] [LIMIT <n>]` over Redis, the `reads`
  tool over MCP, the same answer: the reads oldest first, numbered in log
  order, a page at a time, `next` to send back as `AFTER`. A key's page
  includes every listing that could have returned it, so it says who may
  have seen the key, never less: a `SCAN`'s pattern is matched against
  the key in time linear in the key, whatever the agent wrote (a pattern
  made to backtrack took about a second a record with the matcher `SCAN`
  had, which now uses the linear one too). Only a token that may approve every key
  (its key prefix is empty and it may approve on `main`; approving is not
  held to columns) asks; any other token is refused in fixed words, the
  same whatever it asks. A Redis connection without `AUTH` is answered,
  unless the server requires authentication, since it reads everything
  already. The question is itself recorded under its asker.
  It is answered on the thread that serves the connection, without the
  store and without waiting for a sync: reads noted in the last 100 ms
  and not yet in the log are not listed yet, and `waiting` in the answer
  says some are. A page looks at no more than `LOOKED_AT_ONCE`, about a
  million reads, so a question about a rare key may come back with fewer
  rows than asked, or none, and a `next` to go on from; older reads are
  read from disk then, tens of megabytes at most. The MCP `reads` tool
  syncs the session's own reads first, since nothing else waits on it.
- **The rest of the store treats them as records.** Compaction keeps
  every read, whatever it was written with (they are not puts).
  Replicas receive them as any record and keep them; backups copy them;
  the export prints a `read` line for each. Erasing a subject leaves its
  key names in read records, as it leaves them in commits.
- **The newest reads are kept in memory, the older read from the log.**
  The reads of each record are kept as the log encodes them, about 30
  bytes a `GET` of a 16-byte key in a run of one holder's, up to
  `MAX_READS_IN_MEMORY`, 32 MiB: about the last million. Past it the
  oldest records' reads are let go and only where each record is stays,
  a frame of the log's file or an entry of a compacted base, about 50
  bytes a record that carried reads, however many it carried. A question
  about older reads reads those frames from disk, through a handle of
  its own, beside the store. A read-only token looping `GET` grew memory
  without bound before this; now memory stays at the bound and the log
  grows instead. A storage that cannot be read beside the
  store, such as the simulation's, keeps every read in memory.
- **What a read costs the log, against a write.** A `GET` recorded in a
  run adds 30 bytes to the frame that carries it; a `SET` of a 16-byte
  key to an 8-byte value adds a commit of 85 bytes (branch, holder,
  reason, time, the edit), plus a frame of its own when it is written
  alone. So a token's read grows the log by about a third of what its
  write would, and a store read under tokens ten times for every write
  has a log about four and a half times as long as one whose reads are
  not recorded.
- **Measured** (2026-12-23, a laptop with an Apple M4, 10 cores, macOS
  26, the log on its internal SSD; `cargo run --release --example
  read_record_cost`, the build before reads were recorded against each
  try, run in turn, three runs each; `GET`s pipelined 100 at a time over
  the loopback, each `SET` waiting for its answer; ranges are the lowest
  and highest run). Three tries, each kept for the next:

  | | Before | 1: every read names all | 2: runs named once | 3: and synced alone only when old |
  |---|---|---|---|---|
  | `GET` without `AUTH` | 1.42 to 1.60 M/s | 1.31 to 1.60 M/s | 1.41 to 1.51 M/s | 1.44 to 1.55 M/s |
  | `GET` under a token | 1.42 to 1.52 M/s | 1.34 to 1.43 M/s | 1.31 to 1.37 M/s | 1.30 to 1.35 M/s |
  | `SET`, nothing reading (p50 / p99) | 4.0 to 4.1 / 5.1 to 6.6 ms | 4.0 / 5.4 to 6.8 ms | 4.1 / 5.6 to 6.0 ms | 4.1 / 5.3 to 7.2 ms |
  | `SET`, a token reading 100,000 GETs/s | 4.1 / 5.5 to 7.1 ms | 4.1 / 8.4 to 8.9 ms | 4.1 / 8.5 to 8.8 ms | 4.1 / 5.4 to 5.8 ms |
  | `SET`, a token reading as fast as it can (about 1.3 M/s) | 4.0 / 5.2 to 6.0 ms | 5.1 / 11.2 to 11.8 ms | 4.0 / 8.5 to 8.7 ms | 4.0 / 5.8 to 6.4 ms |

  - **1, every read naming its holder, branch and operation** (66 bytes
    a `GET`): a write carrying 1.3 million reads a second, about 85 MB
    of records, took a quarter longer, and the 99th percentile of a
    write doubled at that rate and was half as long again at 100,000.
  - **2, a run of reads naming those once** (30 bytes a `GET`): the
    median came back to where it was at every rate, and the 99th
    percentile came down at full rate, but stood at 8.5 to 8.8 ms
    whatever the rate. It did not follow the bytes. The thread that
    writes synced the reads alone whenever some had waited since its
    last look 100 ms before, and with reads coming all the time some
    always had: ten times a second a write came while the disk took
    that sync, and waited for it, about one write in 25.
  - **3, the reads synced alone only once the oldest of them has waited
    100 ms**: while writes come, each carries the reads noted before
    it, the oldest waiting is a few milliseconds old, and nothing is
    synced alone. The 99th percentile at 100,000 recorded reads a second
    is within the spread of writes with nothing reading, and at full
    rate half a millisecond above the build before.
  - **A cap on the reads one write's frame carries was not built.** It
    was to be tried if, with runs named once, a write's 99th percentile
    at 100,000 reads a second stayed more than a fifth above the writes
    with nothing reading. It did, but the cause was the sync of reads
    alone, not the bytes a frame carried, and the cap would have sent
    more reads to be synced alone: leaving every read out of the
    writes' frames, tried with the first build, took the 99th percentile
    to 21 ms. With the third try the condition no longer holds.
  - A `GET` without a token is where it was. A `GET` under a token costs
    about 9% more (medians 1.46 and 1.34 M/s): the time, copying its
    fields, and a lock no sync holds.
  - **Again, once the reads held were bounded, refused reads recorded
    and every read command recorded** (the same laptop, this build only,
    three runs at each pace, the machine somewhat busier): `GET` without
    `AUTH` 1.47 to 1.56 M/s, under a token 1.33 to 1.36 M/s; a `SET`
    with nothing reading 4.0 ms, p99 5.0 to 6.6 ms; with a token reading
    100,000 `GET`s a second 4.0 ms, p99 5.1 to 5.4 ms; with one reading
    as fast as it can 3.9 ms, p99 5.1 to 6.4 ms. Where the third try
    left them, within the spread of runs.
- Not taken:
  - **Syncing a read's record before answering it.** Every recorded read
    would wait for a sync, about 4 ms here, where it takes well under a
    microsecond in memory: a connection that waits for each answer
    would read about 250 times a second instead of tens of thousands,
    and every read would wait behind the writes' syncs too. Losing the last 100 ms of read records
    in a crash is the price of not doing that.
  - **A log of reads of its own**, a second file. Two logs have no order
    between them, so a crash could keep a write without the reads made
    before it, and replicas, backups and compaction would each need a
    second stream to carry.
  - **The keys a listing returned.** A page of a thousand cells would be
    a thousand records; the count, with what was asked, says how much
    was seen and lets a key's question find the listing.
- **A replica refuses reads under a token**, in fixed words: "this
  server follows another and cannot record reads made under a token;
  read from the server it follows". It writes nothing of its own, so it
  could only answer them unrecorded. Reads without a token are answered
  as before. This holds until replicas can send their reads on to the
  primary. `UMBRA.READS` is a read too: under a token a replica refuses
  it in the same words. A connection without `AUTH`, on a replica that
  does not require authentication, is answered from the primary's reads
  the replica holds, and by one that holds current values only, which
  keeps none, with an empty page.
- **Stop if** recording costs a `GET` under a token more than a quarter,
  a write's median more than a tenth at 100,000 recorded reads a second,
  or a crash test finds a synced read missing; or if what is kept of
  the reads let go, about 50 bytes a record, passes what the commits
  kept take, in a store that is read far more than written.

## Erasing a subject

Values are encrypted under a key per subject, so that destroying the key
erases the subject while the history keeps its shape (see
[`concept.md`](concept.md)).

- **Values are sealed where they enter the store and opened where they
  leave it.** The log, the tree, history, diffs and merges hold only
  sealed values; a merge or an undo copies them without opening them.
  The command-line tool, the Redis server and the MCP session all open
  the store with its key file, `<log>.keys`. Keys stay in the clear,
  since they are how history and tokens find data; values do not.
- **Sealing is deterministic** (AES-SIV): one value under one key always
  seals to the same bytes, so equal values stay equal and the tree,
  diffs, three-way merges and undo work as before. What this gives away
  is whether a key's value is the same as at some other point, which the
  history's shape already shows. The key's bytes are sealed in as
  associated data, so a sealed value cannot be moved under another key.
- **Sealing sets a key up once** (measured, taken). `aes-siv` expands
  the key of the counter mode inside every call, and works out again
  the block S2V starts from; for a value of a few tens of bytes that is
  most of what sealing or opening it costs. `store/siv.rs` is the same
  construction from the same RustCrypto parts, taking the one header the
  store uses, with both done when the cipher is made. On one laptop,
  for a value of 32 bytes, sealing went from 185–191 ns to 56–57 and
  opening from 181–196 to 72–73; at 4,096 bytes the difference is 5%
  ([`bench/results/2026-11-25-laptop-siv/`](../bench/results/2026-11-25-laptop-siv/)).
  Putting a cipher mode together oneself is where mistakes are made, so
  the tests hold it to `aes-siv`: the same bytes out for every length
  around a block and for long values, each opening what the other
  sealed, and a value changed in any one bit refused. Nothing about the
  format changes; a log sealed by either opens with the other. **Look
  again** if `aes-siv` comes to keep its setup between calls: then the
  crate is the better place for this.
- **The tag's own setup is done once a key as well** (measured, taken).
  S2V takes two CMAC tags for a value, and the `cmac` crate encrypts a
  block of zeros inside each of them, for the two blocks its last step
  adds: two of the eight block encryptions a 32-byte value costs.
  `store/siv.rs` now writes CMAC (RFC 4493) out over the block cipher
  and keeps those two blocks with the key. For a value of 32 bytes
  sealing went from 56–57 ns to 44–45 on one laptop and from 95–97 to
  76–79 on a CI runner, and opening from 69–72 to 57–58 and from
  109–111 to 93–94. **What it costs:** at 4,096 bytes the laptop seals
  and opens about 5% slower than through `cmac` (2,350–2,633 ns to
  2,478–2,540 sealing), for a reason not found; the runner showed no
  difference sealing and up to 3% opening. Values that long are not
  what the store is mostly asked to hold, so the short ones decided. A
  server's rows moved by less than they vary between rounds on that
  runner
  ([`bench/results/2026-11-30-cmac-subkeys-once/`](../bench/results/2026-11-30-cmac-subkeys-once/)).
  The same tests hold it to `aes-siv`, which still uses `cmac`: every
  header length around a block against every value length. The `cmac`
  and `digest` crates are no longer built into the binary.
- **A sealed value names its key by fingerprint**, so opening the store
  checks that every key the log needs is in the key file before anything
  is written, and refuses the log otherwise. A log written without
  encryption is refused too: a store holds sealed values only.

- **A subject is the first two parts of a key**: `player/42/gems` belongs
  to `player/42`. A key with one part, such as `config`, names no subject
  and shares one key for the whole database, so it cannot be erased on its
  own. Giving each such key a key of its own would cost a sync of the key
  file for every new key.
- **Opening every value costs reads about a fifth of their throughput**
  with 50 clients on the laptop, and a durable write about a tenth
  ([`bench/results/2026-11-05-sealed`](../bench/results/2026-11-05-sealed/)).
  When that was measured each read set up AES-SIV for its subject's key,
  and `aes-siv` expanded the counter-mode key inside every operation.
  That setup is gone since ("Sealing sets a key up once", above), and
  the fifth and the tenth have not been measured again. Whether to
  cache opened values, or seal only the columns that need erasing, is
  open.
- **Every read takes one lock around the encryption keys, and stays
  so.** In process, with no network, it is what the latest table's
  quicker lookups wait on: on a 10-core laptop with 50 threads its 99th
  percentile read took 6.1–6.6 µs against the history's 3.3 µs
  (`examples/read_contention.rs`,
  [`bench/results/2026-11-10-laptop-read-order`](../bench/results/2026-11-10-laptop-read-order/)).
  Each thread keeping the last few keys it used, under a lock of its own
  that an erasure wipes, took that to about 1.8 µs. It was not kept:
  over the server a read takes about 110 µs and the 50-client rows did
  not move, and it would have put process-wide state on the path that
  makes an erasure hold for every reader at once. It is worth taking
  again if a workload shows readers waiting on that lock.
- **The first value of a new subject costs a sync of the key file**, on
  top of the log's, **and commits written together share it.** The keys
  of every new subject in a group are made first and made durable with
  one write, before any value is sealed: either all are in use afterwards
  or none, since a value sealed under a key that is not durable could
  never be opened. It showed in a measurement: pipelined `SET`s that each
  brought a new subject ran at 241 a second on the laptop, one sync of the
  key file each, and at about 70,000 with the keys made together. A group
  with a new subject still waits for two syncs, the key file's and then
  the log's.
- **The keys live in their own file next to the log** (`<log>.keys`),
  because the log is append-only and keeps every byte. The key file is the
  one place where something is destroyed: erasing writes it again without
  the subject and renames it over the old file, so a crash leaves the old
  file or the new one, never a mix.
- **A new key is synced before anything is encrypted under it**, so a crash
  never leaves ciphertext whose key was lost.
- **Opening the key file only reads it.** A torn entry at the end, left by
  a crash while a key was appended, is cut when the next key is written,
  after the store has checked that every key its log uses is present. A
  damaged entry with whole entries after it is refused as damage rather
  than read as a torn end: otherwise one flipped bit in a length would
  make every key after it look torn and be cut, which would erase those
  subjects.
- **The key file starts with 16 bytes that say what it is**, as the log
  does: that it is a key file, in which layout, with a checksum. A key
  file of a later version is refused as that. Keys with no header that
  checks out in front of them are refused like damage before the last
  key, since they may be in use; a file with no key in it, with or
  without part of a header, gets its header with the first key, in one
  write that replaces the file. Key files written before this are not
  opened.
- **A key file write that fails leaves the file to be replaced whole.**
  A failed append may have left part of its entry; appending the next key
  after it would bury the torn bytes where they read as damage, and the
  store would not open. So the next write replaces the file with the keys
  in memory instead, as it does after a torn end found when opening.
- **Bytes that do not make a whole entry are a torn end if no whole entry
  follows them**, whatever they hold: a torn append can come out as
  garbage, its length included. If a whole entry, with a length within
  the limit and a matching checksum, follows them, they are damage, and
  the file is refused, since the keys after them may be in use. Damage in
  the last entry therefore reads as a torn end; if the log uses that key,
  the store refuses to open for the missing key before the file is cut.
- **Each key has a fingerprint**, eight bytes of a BLAKE3 key derivation
  from it, so ciphertext can name the key it needs without revealing it,
  and a value whose key was erased can be told apart from a damaged one.
- **Erasing logs first, then destroys the key.** The log records the
  subject, which key, who erased it, why and who approved it, with no
  value; then the key file is rewritten without the key. If the rewrite
  does not happen, the next open finishes it, after the log has checked
  out against the key file. The key is taken out of memory before the
  file is rewritten, so nothing opens under it from that moment, on any
  thread. It stays out if the rewrite fails: a value written to the
  subject afterwards gets a new key, rather than one under the old key
  that finishing the erasure would destroy with the rest.
- **An erased value reads as erased, not as removed.** A cell, a history
  entry and a diff say so, and keep their commit, time, author and
  reason. Writes to the subject afterwards get a new key; the old values
  stay unreadable. A merge conflict on an erased value shows it as
  absent, without saying it was erased.
- **What erasing does not reach**: copies kept below the file system, such
  as blocks a solid-state disk has not reused yet, and copies of the key
  file made before the erasure. A backup drops an erased key with the
  next backup begun after the erasure
  ([Backup and restore](#backup-and-restore)); older copies of that
  backup, and copies made any other way, are the operator's to throw
  away.

## Approving changes

An agent's writes land on its branch, and a person decides what reaches
`main`. Today that person has to know branches, diffs and merges. A
viewer that tried it asked for less: a list of changes waiting, the diff,
and approve or reject. This is the shape agreed with that viewer before
building (`store/approvals.rs`, `server/review.rs`); the viewer's screen
for it is the gate for the first public release, with the speed work.

- **A change waiting is a branch with commits `main` does not have**,
  not approved or rejected yet. Every branch counts, not only agents', so
  a person's experiment on a branch shows up the same way.
- **`UMBRA.PENDING`** lists them: who wrote them and why, when the first
  and the last commit were made, the head commit's id, the base (the
  latest commit the branch shares with `main`, so that the diff from base
  to head shows what the branch changed and nothing `main` changed
  since), how many keys
  change in each table (the first part of the key), whether `main` has
  moved since the branch started, and whether merging would conflict.
  The branch's name is returned but a viewer need not show it. Each
  change is one element, a flat list of field names and values, so a
  viewer that draws Redis replies as tables needs no conversion.
- **`UMBRA.APPROVE <branch> <head> <reason>`** merges the change into
  `main` only if the branch's head is still `<head>`: a person approves the diff they
  saw, and anything an agent wrote after it is refused, not merged
  unseen. A conflict merges nothing and returns the conflicting keys.
- **`UMBRA.REJECT <branch> <head> <reason>`** closes the change without
  merging.
  The rejection is a record in the log with who and why, like an erasure,
  so the list and the history agree after a restart.
- **Who approves is the connection, not an argument.** A connection
  authenticates with a capability token, sent as Redis sends a password:
  `AUTH <token>` or `AUTH <user> <token>` (the user name is ignored), so
  a viewer that keeps a Redis password in its keychain can keep the token
  there unchanged; the token's holder is recorded
  as the one who approved or rejected. Approving needs an operation that
  is never granted together with a branch to write to, so an agent's
  token cannot approve its own change, or any other. A token that can
  approve cannot write; a person who also writes holds two tokens. The
  merge records its approver in `approved_by`. Replies give it as a list
  already, empty when nobody approved, so tools need not change when an
  approval takes two people; the log holds one name until then.
- **A connection that has not authenticated** reads as before and may
  `SET` on the served branch, recorded with `unauthenticated` as who
  rather than an empty name; it may not approve or reject.
  `serve --require-auth` refuses its reads and writes as well; the default
  stays as it is for now.
- **This is the one way a server writes to `main`.** The server still
  serves one branch for `SET`; `APPROVE` writes a merge to `main` and
  nothing else, and only for a token that may approve.
- **The diff is `UMBRA.DIFF`.** Reading a large change a table and a page
  at a time is still to come.
- **`UMBRA.DECISIONS [count]`** lists the approvals and rejections,
  newest first, each one flat array like a change waiting: the decision,
  the branch, the head it was made on, who made it and why, when, and for
  an approval the merge it made. Whoever runs an agent wants to read why
  its change was turned down. An approval is found in the log as a merge
  into `main` that names who approved it; a merge nobody approved is not
  a decision.
- **Refusals say why in their first word**, as Redis errors do:
  `NOAUTH` without a token, `NOPERM` for a token that may not approve a
  key the change touches, `NOTWAITING` with a second word for why
  (`moved`: written to since; `decided`: approved or rejected already;
  `none`: never a change there), `CONFLICT` followed by the keys both
  sides changed. A viewer says something different for each without
  parsing the message.
- **`-` names the state before any commit** in `UMBRA.DIFF`, unless a
  branch is called so. A change whose branch shares no commit with `main`
  has no base; `UMBRA.DIFF - <head>` shows all it holds as added.
- **A change is named by its branch and head, not its head alone.** A
  branch made from another starts at the same head, and the store
  simulation found a rejection landing on the branch it came from when
  the head alone was given. A viewer passes the branch `UMBRA.PENDING`
  returned; a person need not see it.
- **Not in this version:** reopening a rejected change (an agent offers
  it again on a new branch) and approvals that need two people.

## Backup and restore

A store is two files that only make sense together, its log and its key
file. `umbrachyx backup <directory>` copies both as they are at one
moment, `umbrachyx serve --backup-to <directory>` does the same while
the server runs, and `umbrachyx restore <directory>` writes a new store
from the copy.

- **The store begins its own backup, between two writes.** Copying the
  log and then the key file lets a write come between them, and either
  order breaks: an erasure in between leaves a log that needs a key the
  copy of the key file no longer has, a new subject in between leaves
  one that needs a key the copy does not have yet. Either way the copy
  does not open. Begun by the store, the keys and the number of records
  are read at the same moment.
- **Only that moment is taken between two writes; the log is copied
  afterwards, while the store is written to.** Records that were
  acknowledged are never written again, so the bytes of the log up to
  the moment can be read a part at a time, with writes in between, and
  are still the log as it was then. A backup holds the moment it began
  and nothing written after; the next one adds that. This is what lets
  a server back itself up without stopping: a write waits for one part
  to be read (a mebibyte), and never for the place the backup is kept.
  The chain over the log, which the manifest holds, is worked out the
  same way, a part at a time and only over what was written since it
  was last worked out.
- **A server backs up where and when whoever starts it says**
  (`serve --backup-to <directory> --backup-every <seconds>`, every 60
  seconds unless told). No command a client sends takes a backup, names
  the place or reads it, so nothing that reaches the port can make the
  server write a file. The place is checked before the server listens,
  and a place that cannot keep this store's backup stops it from
  starting. After that a backup that fails does not stop the server,
  since what clients wrote is in the log all the same: it says so once
  on standard error, tries again each time, and says when it works
  again. With nothing written since the last backup, nothing is touched.
- **A place that held the backup and no longer does is not started
  over.** When the disk a backup is kept on goes away, the same path is
  another disk, usually the one the system runs on, and a new backup
  begun there would fill it. The server says the backup is gone and
  keeps trying until it is back.
- **What a running server pays for its backup, measured on a laptop**
  (Apple M-series, one disk for the log and the backup, where a sync
  takes 4 ms; `cargo test --release --test server_backup -- --ignored
  --nocapture`, three runs): the first backup of a 23 MiB log took
  0.14 s, and of the 27 to 30 `SET`s a client sent one after another
  meanwhile, half were answered within 4.1 to 4.5 ms and the slowest in
  8 to 11 ms. With no backup, half were answered within 4.0 ms and the
  slowest in 5 ms. No turn the backup took of the store was longer than
  0.5 ms; what the slowest `SET` waited for beyond that was not found.
  This has not been measured on the release machines, with more than
  one client, or with the backup on a disk of its own.
- **A manifest, written last, says which keys go with how much of the
  log.** A backup is a copy of the log's bytes (`log`), the keys the
  store held when its log had `N` records (`keys-N`), and a manifest
  that names `N`, the bytes of `log` those records take, the chain over
  them, the log's name and a hash of the key file; for a compacted
  store also the base its log begins after (`base-N`, see
  [Compaction](#compaction-being-built)), written before the keys. The
  log is copied and synced, the keys are
  written beside the older ones, the manifest is replaced in one rename,
  and only then is the older key file removed. Stopped at any of these
  steps, the manifest names a log and a key file that are both there:
  the backup is what it was before or what the store was when this one
  began, never a mix. A test stops a backup after every write it makes
  in turn and restores each time, and a simulation of 10,000 seeds does
  the same with the power cut or the process killed where the backup is
  kept, commits and erasures between backups and between the turns one
  backup takes of the store, and a restore after every backup.
- **Backing up to the same place again adds what was written since.**
  A place in the log is a record's number, as it is for a replica, and
  the chain says whether the backup holds this store's records up to
  there. A backup of another log, or of a history this store does not
  have (a store restored from an older backup and written to since), is
  refused and left as it was.
- **An erasure reaches a backup with the next one begun after it.** The
  new key file has no key for a subject erased before the backup began,
  and the old key file is removed. A subject erased while a backup is
  being copied is still in that backup, which is of the moment before,
  and leaves with the next. That is as far as it reaches: a copy made of an older backup
  (a tape, a snapshot, a bucket that keeps versions) still holds the
  keys of its day, and restoring it brings back what was erased after
  it. Copies of a backup have to be thrown away on a schedule for an
  erasure to be final, and how long they are kept is how long an
  erasure takes to be. The files that hold keys can only be read by
  their owner on Unix.
- **Only synced records are copied.** What a `plain-async` table has
  answered and not yet written is not in a backup, as it would not be
  on disk after a power cut.
- **Restoring checks everything before it writes anything**: every
  record's checksum, how many records there are and their chain against
  the manifest, and the key file against the hash the manifest holds.
  It refuses to write where a log or a key file exists. The backup is
  only read, nothing is made or locked in it, so it can be restored
  from a copy that cannot be written to, such as a snapshot.
- **A restored store is moved into its place when it is whole.** The
  log and the keys are written beside the place, under names ending in
  `.restoring`, made durable, and then given their names: the log
  first, the keys last. A restore stopped by a signal or a power cut
  while it writes leaves no file at the place, where before it left the
  keys and the start of the log, which opens as a store with only some
  of its records. What it left beside the place is cleared by the next
  restore. Stopped between the two moves it leaves a log without its
  keys, which does not open and says which keys it lacks; `restore`
  then refuses to write over it until it is removed.
- **A store made at the place meanwhile is not replaced.** Nothing holds
  the place while the store is written beside it, so a server started
  there in that time makes a store of its own. The files are given
  their names with a link, not a rename, which would replace that
  store: the link is refused and the restore with it. The log goes
  first because it is the file a server makes when it starts, its key
  file only with its first key: keys moved first would be left at that
  server's place, for it to add its own to. The price is a filesystem
  without hard links, some network shares and exFAT among them, where
  `restore` now fails with the system's error.
- **Two restores to one place do not write each other's files.** The
  one that holds the log beside the place writes both files, until they
  have their names; another is refused and clears nothing.
- **A backup can be asked whether it would restore** (`backup
  <directory> --check`): the same checks, by the same code, and nothing
  written. It opens no store, so it runs where only the backup is. What
  it does not say is what restoring does not check either: that the key
  file holds a key for every subject in the log. A store restored
  without one says so when it opens.
- **A backup is read a part at a time, and restoring reads it twice.**
  The copy of the log can be larger than the memory of the machine that
  restores it. It is read a megabyte at a time, and what is held is a
  part and the record that runs across its end. Checking everything
  before writing anything then takes two reads: one to check, one to
  write. A hash of the bytes is taken both times, and if the second
  differs the copy changed in between: the place restored to is emptied
  again, the keys too, and the backup refused, because a part of a log
  opens as a shorter store. On one laptop a backup of 1,000,000 SETs
  (131 MB of log) took 590 MB to check or restore before and takes 8 MB,
  in the same time to check, and 0.37 to 0.39 s to restore where it
  took 0.35 to 0.36 s (`bench/results/2026-11-25-laptop-restore/`); the second read came
  from the system's cache there, and on a disk that has to be read again
  it costs a second read of the copy.
- **A running server says how its backup goes, and not where it is.**
  `UMBRA.BACKUP` answers any client that reads without a token, and one
  with a token that may approve: how many records the
  backup holds of the store's, how many seconds ago the last backup
  ran to its end, and whether backups fail. The place is
  whoever started the server's to know, and the reason a backup failed
  can name it (a path that is in use, or no longer holds the backup),
  so the reply carries neither: the reason stays on the server's
  standard error. The time is an age the server works out, not a
  moment, so the asker's clock does not enter. `backup --status` prints
  it and exits with 1 when backups fail; a server that keeps no backup
  says so and that is not a failure. A backup is taken only when
  something was written since the last, so this says how the last
  backup went and not that the place still holds it: a place lost while
  nothing is written is found at the next write. `backup <directory>
  --check` is what asks the place itself.
- **On Windows a backup cannot be read while a server writes it.** A
  server that keeps its backup in a place holds the copy of the log
  while it writes one, and for that time a `restore` or a check of the
  place is refused by the system ("another process has locked a portion
  of the file"). Nothing is written by the refused command and nothing
  is wrong with the backup; the command says so and that it can be run
  again. The server holds the place only while a backup runs.
- **A backup read while another finishes is read again.** A backup
  writes its key file, then its manifest, then removes the key file of
  the backup before; a restore or a check that began with the old
  manifest could find its key file gone and call a good backup damaged.
  One that fails is read again if the manifest has changed since, four
  times at most, and reported only when it fails under the manifest it
  was read with.
- **With no record written since, a backup writes nothing.** A key made
  since has sealed nothing that is in the log yet, and writing the key
  file again under the name the manifest holds a hash of would leave a
  backup stopped there with a key file that is not the manifest's.
- **A backup does not write among other files.** A directory that holds
  files and no manifest is refused, and so is a file named `log` there
  that is neither empty nor the start of a log.
- **A first backup writes a manifest that holds nothing before it
  copies anything.** The simulation found why: a power cut during the
  first copy can leave its first bytes as garbage, which then looked
  like somebody else's file and was refused for good. With the manifest
  there first, the copy is known to be a backup's and is started over.
  Restoring such a place says there is no finished backup.
- **A manifest of a later layout is refused as that**, not as damage,
  as a log's header is.
- **Not while a server has the log open.** The log is locked by the
  process that writes it, so the command needs the server stopped. A
  server backs itself up with `serve --backup-to`, to a place named by
  whoever starts it and never by a client.

## Replication (being built)

One store that writes, and others that follow it and answer reads.

- **A replica is fed the primary's log and nothing else.** A commit's id
  is a hash of what the log holds of it, so a store that applies the same
  records in the same order holds the same commits under the same ids,
  the same decisions and erasures, and a log whose records are the same
  bytes
  (`Store::replicate`). Trees and cells are rebuilt on the replica, as
  they are when a store opens its own log.
- **A place in the log is a record's number**, how many records come
  before it, not a byte offset. The log will be split into files and
  given a header before the first public version; numbers stay true
  through that, offsets would not. Backup and reading old history from
  disk will name places the same way. The log keeps where each record
  ends, eight bytes a record.
- **Only synced records are handed out.** A record gets its number when
  its sync returns, and a replica asks for what comes after the records
  it holds (`Store::log_after`). A replica holding a record its primary
  then lost in a crash would have another history; the simulation checks
  at every ask that it never does.
- **Before sending, the two compare a chain.** Each record's frame is
  hashed onto the chain of the records before it (BLAKE3), so equal
  chains after as many records mean the same records. A replica that
  holds another log's records is refused rather than appended to. The
  chain is worked out when asked for, from checkpoints every 1,024
  records, so a store nobody follows pays nothing: hashing on every
  append cost a one-key commit about 0.3 µs of its 3.7.
- **The replica asks; nothing is pushed.** It says which log it holds,
  how many records, and the chain over them, and is answered with the
  records after those or with why none are sent (`store::follow`). A
  primary keeps no list of replicas and owes a slow one nothing. An ask
  is also the news that everything before it is on the replica's disk,
  which is what acknowledging a write only once a replica has it will be
  built on. Pushing would save a round trip per batch; it is not built
  until a measurement shows the round trip matters.
- **A replica starts as a restored backup of its primary.** That gives
  it the log's name and the keys in one step that already exists. With
  no records the chain says nothing, so the name is the only thing that
  tells an empty replica from a store that has nothing to do with this
  primary; a primary asked by a log of another name sends nothing.
- **What does not fit is refused, and the replica stops asking.** A
  primary that holds fewer records than the replica, or other records
  under the same name (one of the two was written to apart from the
  other), sends nothing. Neither mends itself, so the replica does not
  try again; it keeps what it has.
- **An answer is taken in only if it starts where the replica's log
  ends.** The answer says which ask it answers. One that arrives twice,
  or after a later one, is left.
- **A store that follows takes no writes of its own.** The refusal is
  in the committer, behind every way in, not in the server's list of
  commands: commits, puts and decisions sent to a following store are
  answered with an error, whoever sends them
  (`Committer::start_following`). One record written apart from the
  primary and the replica can be sent nothing more.
- **What a replica is sent in one answer is written with one sync.**
  Syncing each record would hold a replica to one disk sync per record
  while its primary writes many with each.
- **Answering a replica takes turns between writes**, as a backup does:
  the chain is worked out a megabyte a turn, an answer is at most a
  megabyte unless one record is longer (a record is never cut, so it is
  then an answer on its own), and each turn first lets a waiting writer
  go.
- **The network is in the simulation.** Between the simulated replica
  and its primary, answers are lost, arrive late in place of another,
  are cut short and have bits flipped, while both stores crash and lose
  power. A real connection checks its bytes and keeps their order; a
  replica that is right whatever arrives is right on any connection,
  and after one is made again.
- **Records are read through the store's own file handle.** The log file
  is locked, and on Windows no other handle can read it.
- **An erasure reaches the replica as a record and destroys its copy of
  the key.** A replica that is not connected still holds the key until
  it is: an erasure is finished on the primary at once and on each
  replica when the record arrives. That is shown, not waited for.
- **A server says where its last erasure is, and counts the replicas
  asking that do not hold it yet.** `UMBRA.REPLICATION` gives how many
  records the log held once its last erasure was written: a copy of the
  log holds every erasure's record once it holds that many, and each
  replica already says how many it holds. A server that feeds replicas
  adds how many are asking now and how many of those said they hold
  fewer. Numbers only, since any client may ask. Two limits. A server
  knows no replicas but those that ask: one that is switched off or
  stopped following is not counted once its connection has ended, one
  cut off without closing it for a minute longer, and it is the one
  that still holds the key, so "none behind" is of the replicas asking and
  not of every copy there is. Showing which replicas there are needs
  them named, which goes with deciding which certificate may ask for
  keys. And holding the record is not the key destroyed: a replica
  whose key file could not be written says so in its own status, and
  finishes the erasure when it next opens. An ask that is refused is
  not counted, since what it says it holds means nothing.
- **A key travels when a replica asks for it, never with the records.**
  The log holds no key, so that destroying a key erases, and a copy of
  the log stays unreadable without the key file. A replica that is sent
  records sealed under keys it lacks asks for those keys by their
  fingerprints, which the sealed values carry. It keeps a key only if
  its fingerprint is one it asked for, under the subject the records
  name, and has it synced in its key file before it writes the records:
  the other order could leave records on its disk that it can never
  read. Every answer says which key it is about, so one that arrives in
  place of another is seen to be and asked for again. Asking costs a
  second exchange, only for answers that bring a subject the replica
  has not seen.
- **Keys travel only between servers that show each other
  certificates** (`serve --replication-cert --replication-key
  --replication-ca`, three PEM files). The servers then speak TLS 1.3 on
  the replicas' port. A primary answers only a replica whose certificate
  the named authority signed; a replica asks only a primary whose
  certificate it signed for the host given to `--follow`, so following
  by address needs the address in the certificate. Neither check can be
  switched off, there is no older protocol to fall back to, and a
  server given certificates does not talk to one without. Whoever runs
  the servers makes the certificates and their keys; the server only
  reads the files.
- **That keys go nowhere else is in how the code is built, not in a
  setting.** The command that asks for keys is answered only on a
  connection that holds the proof of a finished handshake, which nothing
  but the handshake makes; a replica sends it only on such a connection.
  On a port without certificates the command does not exist, and the
  replica stops at the first record whose key it lacks, as before keys
  travelled. Telling the server "this network is safe, send keys anyway"
  was the alternative, for use inside a tunnel: the server could not
  check it, and a wrong word would put keys on the network in the clear.
- **Without certificates replication still runs, for measurements and
  trials**: nothing between the servers is encrypted, which `serve` says
  when it starts, and the replica is given the key file by hand, which
  covers the subjects that existed then. The port clients use is not
  encrypted either way; that is a decision of its own.
- **A connection that fails its handshake is closed without a word**,
  and so is one more replica than the sixteen answered: a reason would
  go out in the clear to whoever connected. A replica has ten seconds to
  show its certificate, from its first byte to its last, since its place
  among the sixteen is taken from the moment it connects; a limit on
  each read alone would let sixteen connections that send a byte now
  and then keep every replica out.
- **Every certificate the authority signed is a replica's, with every
  key.** A primary does not tell one certificate from another: whoever
  shows one the authority signed is sent the log and any key asked for.
  So the authority named to `--replication-ca` is to sign these servers'
  certificates and nothing else, and a certificate that leaks is ended
  by replacing the authority; nothing here reads a list of revoked
  ones. Naming which certificates may ask is with the roles to come.
- **A key destroyed before the replica had it: the replica is sent
  everything through the erasure.** A subject first written after the
  replica was made, and erased before the replica caught up: the
  primary has no key to give. Its log holds the erasure, so it says
  where, and the replica asks again for all the records through it,
  beyond the megabyte an answer otherwise holds. Values and erasure
  then go to the replica's disk with one write, never readable there,
  as they no longer are anywhere. Taking the values alone would leave
  records without key or erasure, which would not open again after a
  restart, since a store that opens checks that it holds every key its
  log needs; a note on the replica's disk saying "destroyed" would be a
  second thing for that check to trust, and a change to the key file.
  This needs neither.
- **Up to 16 MiB at once, and past that the replica is refused.** The
  primary reads such an answer in one turn between writes, and both
  ends hold it in memory. A value and its erasure further apart than
  that, with the replica behind both, is answered `TOOFAR`: the replica
  stops, and is to be made again from a new backup. An answer that
  does not reach the erasure it was asked through did not arrive whole,
  and is asked for again.
- **A subject erased and written again has two keys on the way.** A
  subject has one key in a key file, so a replica that still holds the
  old one cannot keep the new one until the erasure is in. When both
  come in one answer it takes in the records up to the erasure, and is
  sent the rest again. It cuts nowhere else: before an erasure the
  records might need a key destroyed further on.
- **One shape still stops a replica**: that cut cannot be made, because
  the records before it hold values of another subject whose key was
  destroyed first and whose erasure comes after. The replica then
  needs the new key before the old one's erasure, and a key file holds
  one key a subject. It takes nothing in and says a key was destroyed.
  In the simulation (10,000 runs of 64 steps over twelve subjects, an
  erasure in 8% of steps, erased subjects written again all the time) a
  replica ended this way in 185 runs; before it asked through erasures,
  in 1,575. Letting a replica hold a subject's old and new key for the
  moment between is what would end it, and changes what a key file may
  hold.
- **The simulation carries keys over its network too.** Answers that
  hold keys are lost, arrive in place of others, are cut short and have
  bits flipped, while the replica crashes, loses power and fails to
  write its key file. Checked: it opens again every time, keeps no key
  but the one asked for, and stops only for a key that was destroyed.
  It found that a replica whose key file failed while finishing an
  erasure left the records after that erasure in its log and out of its
  memory; every record taken in is now applied, and the key file is
  finished when the store next opens.
- **A replica is a client of its primary, on a port kept for
  replicas** (`serve --feed-replicas-on <port>`). It sends one command,
  `UMBRA.LOG.AFTER`, with what it holds, and is answered with one value
  or an error whose first word names the refusal. Two reasons for a
  port of its own. The command needs no token and answers with every
  branch, values still sealed, so it should be open to the replicas
  and nobody else, which a port can be and a command cannot; a server
  not started with the option hands its log to nobody. And an answer
  waits for a turn between writes, which the threads that serve
  clients never do: a replica asks all the time, and answered there it
  would hold up every client of the thread that answered. Each replica
  has a thread of its own, sixteen at most; one that says nothing for a
  minute is closed, so a replica that went without closing does not
  keep its place.
- **A replica listens whether or not its primary can be reached**
  (`serve --follow <host:port>`), and answers reads with what it holds.
  When no answer comes it says so once and keeps asking every second.
  When it is refused, or cannot take in what it was sent (a key it was
  not given, its own disk), it says why, stops asking, and goes on
  answering reads: asking again would get the same answer.
  `UMBRA.REPLICATION` says which of these it is and how many records it
  and its primary hold, to any client; where the primary is it does not
  say, as no reply says where a backup is kept.
- **Writes to a replica are answered `READONLY`**, the word Redis and
  Valkey use, which clients know.
- **A primary holds the ask of a replica that has everything** until
  something is written, a second at most, and then answers with it. A
  replica that asked again every millisecond put up to a thousand asks
  a second, two turns each, in front of an idle primary's writers; held,
  it is one a second. On a laptop whose disk takes 4 ms to sync it does
  not change how soon a replica holds a write: 4.0 to 4.1 ms after the
  primary answered, with or without, which is the replica's own sync
  (median of 300 writes, one client, both servers on one machine, three
  runs each). Whether it does on a disk that syncs in a tenth of that
  is not measured.
- **A server can be started to answer a write only once a replica
  holds it** (`serve --wait-for-replica <seconds>`). A replica's ask
  says how many records it has on its disk; once the log's name and the
  chain over them have checked out, the primary counts them as held.
  The writer of a group waits for that count to reach its records
  before anyone in the group is answered, and lets replicas be answered
  while it waits. So an acknowledged write is on two disks. The test:
  two processes, eight clients, the primary killed with SIGKILL at a
  random moment, and every acknowledged `SET` read from the replica at
  once; 100 rounds, 72,964 writes, none missing. Without the option the
  same test finds a missing write in its second round.
- **A write no replica held in time is answered `NOTREPLICATED`, and
  the writes after it `NOREPLICA`.** The first is in the primary's log
  and readers see it; it is sent on when a replica comes. Answering it
  `OK` would say it is on two disks, and waiting for ever would hang
  every client of a server whose replica is gone. The writes after it
  are refused before they are written, so the log does not fill with
  writes that would be answered the same way, until a replica holds
  everything the log does. A word of its own for each lets a client
  tell "not written" from "written here only". `UMBRA.REPLICATION` on
  the primary says how many records a replica holds and whether writes
  are refused.
- **What waits and what does not.** Commits, puts to `plain` tables,
  approvals and rejections wait. Puts to `plain-async` tables do not:
  they are answered before they are on this server's own disk; while
  writes are refused for want of a replica, they are refused with the
  rest. Reads see a write before a replica holds it. A question about
  the history asked while a write waits for a replica is answered from
  what is written by then, that write included, and does not wait with
  it: the threads that serve clients answer such questions, and a
  replica that had gone would hold them, and every client they serve,
  for as long as the limit. Commits queued behind the waiting write are
  not written first, as they otherwise are before a question; a client
  still reads what it wrote, because a server answers its commands in
  order. A decision is a write and waits its turn. After a restart the primary
  counts nothing as held until a replica asks again.
- **What waiting costs is not measured on two machines.** With both
  servers on one laptop and one disk (sync 4 ms), a `SET` from one
  client takes 7.9 ms when the primary does not wait and 8.0 ms when it
  does (median of 300, three runs each); alone, the server answers in
  4.0 ms. The two servers sync to the same disk in turn, which is most
  of that, and says little about two machines.
- **A replica can be started to keep current values only**
  (`serve --follow --current-values-only`): every value on every branch
  as it is now, no tree and no record of commits. What a replica that
  keeps the history holds grows with every write to its primary, and
  most of it is the past, which a server that only answers `GET` never
  reads. On a laptop, both servers on it, after two passes of a million
  SETs over a million keys such a replica held 193 MB where one that
  keeps the history held 1,432 MB, 40 bytes for each SET of the second
  pass against 676, and answered again 3.2 s after a restart against
  9.3 s ([`bench/results/2026-11-20-laptop-replica-memory/`](../bench/results/2026-11-20-laptop-replica-memory/)).
  Reads are no faster: 460 to 510 ns from either, in the process. That
  agrees with the entry above that found a hash index beside the tree
  not worth having; this is taken for the memory, not for the read.
- **It is a way of opening a log, not another kind of log.** The
  replica's log on disk is whole, and the same files opened without the
  option hold the history, with the same commits under the same ids. So
  the role is put on and taken off by restarting, nothing is converted,
  and such a replica can still be made the primary. Its restart still
  reads the whole log, and holds the file's bytes while it does: what is
  bounded is what it holds afterwards.
- **Only a store that follows may be opened so.** Merging, finding a
  conflict and carrying out an approval need the tree, so a store that
  holds current values only refuses every write of its own before
  anything is made or written, and the option is refused without
  `--follow`.
- **Asked about the past, it says it keeps none**: `UMBRA.HISTORY`,
  `UMBRA.LOG`, `UMBRA.DIFF`, `UMBRA.CELLS`, `UMBRA.PENDING` and
  `UMBRA.DECISIONS` are answered `NOHISTORY`. Without that it would
  answer from an empty tree that a key has no history, which reads as
  nothing having happened. Inside the store, the reads that can refuse
  do (`NoHistory`); those that return a list return an empty one, so
  whoever builds on the store asks `keeps_history` first, as the server
  does. `UMBRA.REPLICATION` and `UMBRA.TABLES` say
  what the server holds, and `UMBRA.BRANCHES` still names each branch's
  head, which is known without a record of the commit.
- **How it is held**: every key as a table declared `latest` holds its
  keys, in the map beside the tree, whatever the table was declared;
  tables with no history at all stay as they are. Reads go to the tree
  first and then to that map, as before, so no reader changed. One
  thing a client can see: `SCAN` walks that map in no order, where it
  walks the tree of a table with history in key order, so on such a
  replica a walk during writes may return a key twice or miss one, as it
  already may for tables with no history. In the
  simulation every other replica runs this way, with and without
  encryption: it reads what its primary reads key by key, erased
  subjects included, and opened as any store at the end it holds the
  same history and decisions.
- **To come:** the one shape that still stops a replica; what
  TLS costs a write that waits for its replica, which is not measured;
  and measurements with one
  writer and several readers next to Valkey and PostgreSQL set up the
  same way.

## Engines per table (being built)

Every value pays for the full history and the ordered tree today, and that
is where Umbrachyx loses to Valkey: about 3 KB kept per SET against
Valkey's 17 bytes, and a GET that walks the tree (315 ns) where a hash
table takes 31 ns. Some data needs neither: a player's position or a
session is read by key, and only its current value matters. So a table
can be declared to keep only its latest value, the way MySQL lets a table
choose its storage engine.

- **What differs is only how a table is held in memory. The log stays one
  log.** Every engine writes through it, and no write is acknowledged
  before it is synced, except to a table declared `plain-async` (below).
  One log also keeps a commit that touches tables of different engines
  atomic, and keeps the crash tests one set.
- **The log still holds everything**, whatever a table's engine drops
  from memory. Disk use and restart time do not change; reducing those is
  compaction (below), a separate step.
- **A table is declared before anything is written to it**, on any
  branch. Changing the engine of a table that has keys would mean
  rebuilding it from the log, which is not built, so it is refused; the
  store as written then stays equal to the store as the log replays.
- **A table is the first segment of a key**: `player/42/gems` is in the
  table `player`. The subject that erasing works on stays the first two
  segments.
- **Which engine a table uses is a record in the log**, so replaying the
  log gives the same tables every time. A table never declared keeps its
  history, as every table does today.
- **Two engines that keep commits** (two more keep none; see [Tables
  that keep no history](#tables-that-keep-no-history-plain-and-plain-async)):

  | | History (today's) | Latest |
  |---|---|---|
  | Held in memory | the prolly tree and the cells of every commit | a HAMT of current values |
  | GET | walks the tree | one hash lookup |
  | Range scan | in key order | reads every entry |
  | Past values and undo | all of them | none |
  | Branches | one pointer | one pointer (the HAMT is persistent too) |
  | Diff and merge | the tree's | between branch heads only; a three-way merge over the keys a branch wrote |

- **A latest table still branches.** An agent's writes always go to a
  branch, so an engine without branches could not take them. That is why
  it is a HAMT and not a plain hash table, which would be copied whole for
  every branch. Off `main`, a commit keeps the values it wrote and the ones
  they replaced, so a merge can tell a conflict: for each key that differs
  between the two branches now, the value where the branch first wrote it
  is compared with both sides. When one side is `main`, which keeps no
  such values, a differing key the branch did not write was changed on
  `main`. Those values are kept for good for now; dropping them once the
  branch is merged is not built.
- **On `main`, a latest table keeps no past.** A commit there keeps no
  cells for it, so a diff that reaches into the past of `main` cannot
  include it, and says which tables it left out. A diff between two
  branch heads compares the two HAMTs, and a commit off `main` against its
  parent uses the values it kept. Undo leaves latest tables as they are.
- **The HAMT carries no Merkle hashes.** A diff skips every subtree the
  two sides share by pointer, which is every untouched one when both come
  from the same line of history, as a branch and its base do; HAMTs built
  apart still diff correctly, reading more. Keys are placed by SipHash
  with a key drawn once per process, so keys chosen to collide cannot pile
  into one node; nothing leaves the process in that order, since every
  listing and diff is sorted by key. Proofs over a latest table would need
  the hashes back.
- **A table is declared from the command line**, `umbrachyx table pos
  latest --who W --why Y`, with who and why kept in the log like a commit,
  by whoever runs the store, a person or an agent working for one. Not
  from the Redis server or the MCP session: a token reaches keys, not
  tables, so a session bound by a token cannot change what a table
  keeps.
- **Tools can tell the tables apart.** `UMBRA.TABLES` answers
  `{"default":"history","tables":[{"name":"pos","engine":"latest"}]}`; a
  table not listed keeps its history. `UMBRA.HISTORY` on a key of a latest
  table answers `-NOHISTORY table 'pos' keeps only the latest value`: the
  first word of a Redis error names its kind, as `WRONGTYPE` does, so a
  tool can tell "no history kept" from a failure. `UMBRA.CELLS` leaves
  latest tables out and `UMBRA.DIFF` leaves them out where `main` kept no
  past; both name them in `omitted_tables`, an empty list when nothing was
  left out. The current values are still read with `SCAN` and `GET`.
  Reading a key of a latest table as an older commit left it is refused
  (`StoreError::NoPast`) rather than answered as empty: without its past,
  the table cannot tell a key that held nothing then from one it no
  longer remembers.
  `UMBRA.CELLS` names every latest table on every page, whatever the
  branch holds. The MCP `diff` tool names left-out tables too, but only
  those its token may read: for each table, it asks the token to read a
  key of it built from what the issuer granted (the key prefix and each
  column), so expiry and every narrowing count, and an expired token is
  refused. A token narrowed below its issuer's grant may not be told of a
  table it could read; it is never told of one it cannot.
- **Not built**: a way for others to plug in engines, and a log per
  engine.
- **No append-only engine for events, for now** (decided after the
  latest engine's numbers). Events are rows written once under new keys.
  A latest table already held those for about 780 bytes a SET where the
  history held about 2,400 when this was decided (since then the history
  stopped keeping trees and holds about as little on a branch; see "The
  store") (the first pass of `bench/memory.sh`, every
  key new), and an event that is never changed loses nothing by keeping
  only its latest value. What an append engine would add is reading rows
  in the order they were written, and nothing reads that way yet: the
  server's `SCAN` has no order, and there is no time-range command. It
  would also need its own answers for `UMBRA.HISTORY`, `UMBRA.CELLS` and
  `UMBRA.DIFF`, which tools would have to learn. **Build it when** a
  command or a user needs rows in written order, or when events in a
  latest table measure at more than half the memory per row of an append
  engine prototype.
- **Stop if** the latest engine does not at least halve the memory kept
  per SET in `bench/memory.sh`, or makes neither SET nor GET at least 10%
  faster; or if its branches fail the deterministic simulation or the
  hijacked-agent tests.
- **Measured on 2026-11-10** (`docs/comparison.md`, "Memory" and "A
  table that keeps only latest values"): about 630 bytes a SET against
  about 3,090 with history, a fifth. `GET` while 50 clients write was 11%
  faster, `GET` from one client 8%, `SET` the same, and `GET` from 50
  clients 4% slower with its slowest reads 3.6 times the history's. The
  simulation and the hijacked-agent tests pass. Memory and one `GET` row
  clear the bar, so the engine stays. The 50-client reads were explained
  the same day: they followed a long run of `SET`s, and run in the
  history's order they are 3% faster with about the same slowest reads
  ([`bench/results/2026-11-10-laptop-read-order`](../bench/results/2026-11-10-laptop-read-order/)).

### Tables that keep no history (plain and plain-async)

The history is what Umbrachyx is for, and it is also what a write pays
for. Beside Valkey on the release machine, writes that keep their history
lose wherever many arrive at once: about half its rate from 64 and 256
clients, and a sixth of it when 50 clients send 64 at a time
([`bench/results/2026-11-16-aws-m6id.xlarge`](../bench/results/2026-11-16-aws-m6id.xlarge/)).
A session, a cache, a counter or a log line nobody edits has no use for a
past, and someone choosing a store for those reads only the write rate.
So a table can be declared to keep no history at all.

- **A plain table keeps the current value of each key and nothing else.**
  No commit, no branch, no author, no reason, no undo. A write to it is a
  *put*: it replaces the value, and every branch reads the new one at
  once, because there is one map and not one per branch.
- **Why not make the latest engine faster instead.** A profile of the
  release machine under writes sent 64 at a time showed the one thread
  that writes at 98% of a processor, three quarters of it in the
  persistent map: copying the path to a key and freeing the old one, so
  that readers and branches keep theirs
  ([`profile.txt`](../bench/results/2026-11-16-aws-m6id.xlarge-plain-spike/profile.txt)).
  That copying is what a branch is made of. Taking away the history but
  keeping branches gained a third to three quarters and stopped near
  115,000 writes a second; changing a hash map in place reached about
  500,000, against Valkey's 607,000 with every write synced
  ([`spike-in-place.csv`](../bench/results/2026-11-16-aws-m6id.xlarge-plain-spike/spike-in-place.csv),
  a prototype; the release rows are in `docs/comparison.md`). The latest
  engine stays for what it is: a table that needs no past but whose
  writes are still reviewed on a branch before they reach `main`.
- **What it gives up is said by the tools, not left to be found out.**
  A commit that names a key of a plain table is refused, and so is a put
  to any other table. `UMBRA.HISTORY`, the `history` command and the MCP
  `history` tool answer that the table keeps only the latest value;
  `UMBRA.CELLS` leaves the table out; every diff names it in
  `omitted_tables`, between branch heads too, since no commit holds its
  writes; a read at a past commit is refused. Merge, approve and revert
  never see it. `GET`, `SCAN`, `TYPE` and `TTL` read it like any other.
- **An agent may write a plain table directly: this is the one write no
  branch holds for review.** Everywhere else an agent's write lands on
  its branch and a person merges it. A plain table has no branches, so
  that rule cannot hold there, and declaring a table plain is choosing
  that. What still bounds the agent is its token, asked for every key as
  for a commit; and only tables someone declared plain can be written
  this way, so a hijacked agent cannot reach a table that keeps its
  history by calling the other tool
  ([`agents.md`](agents.md)). The MCP session has a `put` tool for it,
  separate from `commit`, whose description says there is no review and
  no undo; the Redis server sends a `SET` whichever way the key's table
  is held. Nothing records who wrote a value: if that matters, the table
  should keep its history.
- **Without `--require-auth`, any client that reaches the server writes
  a plain table for every reader.** A `SET` to a table that keeps its
  history from such a client lands on the served branch, where a person
  still reviews it; a `SET` to a plain table has no branch to land on.
  A server that takes writes from clients it does not trust should
  require tokens, or have no plain table those clients' keys can reach.
- **A put goes through the same log.** Two record kinds were added: puts
  alone, and commits and puts together, so writes of both kinds that
  arrive together still share one sync and one frame, and a crash keeps
  all of them or none. Replaying the log gives the same values, and a
  replica gets puts as it gets commits.
- **The map is a hash map in 64 parts, each behind a reader-writer
  lock**, shared by the thread that writes and the threads that read. A
  read holds one part for one lookup, so it can wait for a write to that
  part for as long as an insert takes, never for a sync. The history's
  tree and the latest engine's map never make a reader wait at all; that
  was traded for the write rate. Keys are placed by a hash keyed once per
  process, so keys chosen to collide cannot pile into one part.
- **`SCAN` lists a plain table's keys last, in no order**, a page at a
  time. A walk with nothing written to those tables meanwhile returns
  each key once. A key added or removed during the walk can reorder the
  others, so a key that never changed may be returned twice or missed,
  which is less than Redis promises.
- **The log holds every put**, also the values since overwritten, until
  it is compacted ([Compaction](#compaction-being-built), below, with
  the store closed): then each key's last put is what is left of them.
  Between compactions a plain table saves memory and time per write,
  not disk, and a restart reads every put made since the last one.
  `bench/restart.sh` measures a log never compacted.
- **Nothing expires.** There is no `EXPIRE` and `TTL` always answers -1,
  so a plain table is not yet a cache that empties itself.
- **`plain-async` is a plain table whose `SET` is answered before it is
  on disk.** That is how Redis and Valkey are mostly run
  (`appendfsync everysec`), and a store that cannot be run that way is
  not compared with them at all by someone who wants it. It is a
  separate engine, named in the declaration and in `UMBRA.TABLES`, so
  the promise is read off the table and cannot be changed under it by a
  server flag.
- **What a `plain-async` table promises:** a `SET` is read by every
  client from the moment it is answered; it is on disk within the
  server's `--sync-every` (one second unless told otherwise, the same as
  `everysec`); if the process or the machine stops first, the last
  writes answered are lost and nothing else. What comes back is
  everything answered up to some moment, never a later write without an
  earlier one.
- **How.** Such a put is applied and answered, and held in memory.
  The next record written for any reason, a
  commit, a put that waits, a new branch, carries the held puts first,
  in the same frame when it fits; otherwise a timer writes them. So the
  log keeps the order things were answered in, and a write that waited
  for the disk never survives without the puts answered before it. The
  log still has at most one unsynced frame, so recovery is unchanged.
  What is held is bounded, at 4 MiB when this was written and at 48
  since (below): past it a put waits for the disk like any other.
- **The thread that reads a put holds it** (measured, taken). A put
  that waits for no sync was still handed to the one thread that
  writes, which applied it and woke the serving thread with the answer:
  two wakes and several locks for a few hundred nanoseconds of work,
  and every value sealed by that one thread. Now a serving thread seals
  the values it read itself, on as many threads as serve, and then
  takes the turn to write for as long as holding them takes: the puts
  of one connection together, under the store's lock, so the map and
  the held puts keep one order and everything above still holds as
  written. It never sleeps for them. It looks for the turn for 100
  microseconds at most (none on a machine with one processor), and only
  while whoever has it is another thread holding puts: if a write that
  waits for the disk has the turn or is queued, if something is queued
  that they must not go ahead of, or if as much is held already as may be, they go
  to the thread that writes as before. Looking through a sync was tried
  first and kept every connection of the serving thread waiting: beside
  clients writing a table with history, in a Linux container, reads
  fell from about 200,000 a second to 65,000–108,000 and their 99th
  percentile rose from 0.18 ms to 0.9; not looking then, 188,000–193,000
  and 0.18. Only the store makes keys: a subject's first value is sealed
  there, and the serving threads seal for the subject from then on.
  On one laptop, two builds in turn (`bench/ab.sh <old> <new> 3
  plain-async`,
  [`bench/results/2026-11-25-laptop-plain-async/`](../bench/results/2026-11-25-laptop-plain-async/)),
  writes a second went from 42,500 to 63,000–65,000 from one client,
  144,000–146,000 to 220,000–223,000 from eight, 207,000–209,000 to
  241,000–242,000 from 64, and 1,000,000 to 1,200,000 sent 64 at a
  time. Tried on the way and not
  kept: looking for the turn for 20 microseconds (with two serving
  threads four puts in five went to the thread that writes after all)
  and for 2,000 (fewer writes than 100), and a higher bound on what is
  held (48 MiB gave a tenth more sent 64 at a time, and was not what
  held the rate down). A subject for every key changes nothing while
  the subjects are new, since each new one waits for the key file
  ([#36](https://github.com/meta-taro/umbrachyx/issues/36)), and gains
  as above once they have keys. The release machines have not measured
  it.

- **A put is answered while the puts before it are synced** (measured,
  taken). Writing the held puts holds the store for as long as the disk
  takes, and a put that came meanwhile went to the thread that writes
  and waited: once every `--sync-every`, and whenever 4 MiB was held,
  nobody was answered for the length of a sync. The slowest write of
  every row showed it — about 20 ms on the release machine and 100 ms
  on a CI runner, against Valkey's few, whose sync is on a thread of
  its own. Two things changed. While the store syncs, a serving thread
  holds its puts beside it: applied to the map, which takes puts
  without the store, in the order they come, and taken into the store
  when the sync ends, behind the puts just written and ahead of
  anything queued; within the same bound as the puts being written,
  so no more is ever ahead of the disk than before, and never for a
  connection with writes of its own still queued, which they must not
  go ahead of. And the thread that writes is told when half of the bound is held and
  syncs then, so that the sync is this one, which puts are answered
  through, and not the one a put that found no room would cause. What
  a plain-async table promises is as before: the log holds the puts in
  the order they were answered, a power cut loses the tail of them, and
  the next sync is due `--sync-every` after the last began, so a put
  held beside the store waits no longer than one held in it, unless a
  sync itself takes longer than that. The simulation takes this path:
  in 12,291 syncs over 10,000 seeds puts were held beside the store,
  1,057 of those syncs failed, and what came back was what had been
  answered up to some moment every time. Tried first and not kept: the
  two times a serving thread waits. On the CI runner, not staying awake
  for 50 microseconds before sleeping gave 72,569 writes a second from
  64 clients against 85,281, and not looking for the turn gave 82,359;
  one serving thread gave 87,367 there and less than two everywhere
  the client had processors of its own
  (`ci-runner-waiting.csv` in the folder below). One round in four then
  still had a write that waited a sync's length. Counted in the server
  ([`bench/results/2026-11-30-ci-runner-puts-queued-behind-a-sync/`](../bench/results/2026-11-30-ci-runner-puts-queued-behind-a-sync/)),
  two or three puts for each sync looked for the turn after the sync
  had taken it and before it had made the place beside the store, found
  a turn that may wait for the disk, and queued behind it. The turn now
  says, from the moment it is taken, that it was taken to write held
  puts, and a put that finds it so looks for that place for as long as
  it would look for the turn. On a runner whose syncs took 19 to 39 ms,
  the slowest write from 64 and 256 clients was 1.0 to 5.1 ms in eight
  rounds of eight.
- **Up to 48 MiB of answered puts may be ahead of the disk, where it
  was 4** (measured, taken; it overturns "a higher bound, not kept"
  above, and was the owner's decision). When 48 MiB was first tried, a
  put waited for every sync anyway, and the bound gave a tenth more.
  Since puts are answered through a sync, the bound is what is left:
  sent 64 at a time to a disk whose sync takes tens of milliseconds,
  more than 4 MiB comes during one sync, and a put that finds no room
  waits for the disk. On one CI runner of four virtual CPUs, each bound
  and Valkey in turn for five rounds
  ([`bench/results/2026-11-30-ci-runner-bound-on-held-puts/`](../bench/results/2026-11-30-ci-runner-bound-on-held-puts/)),
  the median of writes a second sent 64 at a time was 685,401 with
  4 MiB, 987,167 with 16 and 1,047,669 with 48, against Valkey's
  856,531 with `appendfsync everysec`; one write in a hundred waited
  78 to 154 ms, 62 to 80, and 5.6 to 7.1, against Valkey's 9.2 to 10.5.
  The rows from 1, 8, 64 and 256 clients never reach the bound and did
  not move. What it costs: a failure can lose up to 48 MiB of puts that
  were answered, not 4, and that much more memory can be held at the
  worst. What a plain-async table promises in time is unchanged — the
  tail of what was answered, never more than `--sync-every` of it —
  and Valkey with `everysec` has no bound in bytes. 48 and not more:
  the held puts are written as one record, and a record takes 64 MiB. Syncing on
  a thread of its own, the store let go, would have done as much and
  touched what every other write relies on — a record is in the log
  when it is durable — so it was not tried. On a CI runner of four
  virtual CPUs, old and new in turn
  ([`bench/results/2026-11-26-puts-through-a-sync/`](../bench/results/2026-11-26-puts-through-a-sync/)):
  the slowest write from 64 clients 94–97 ms to 3.0–4.3 in three
  rounds of four and 96 in the fourth (Valkey 5.0–5.8), writes sent 64
  at a time 773,000–807,000 a second to 983,000–1,035,000 (Valkey
  971,000–1,011,000). Sent 64 at a time on that disk, more comes
  during one sync than may be held ahead of it, and one write in a
  hundred still waits about 70 ms. On a laptop, writes sent 64 at a
  time 1,283,000–1,294,000 to 1,682,000–1,898,000. Not yet measured on
  the release machine.
- **The map hashes a key once, and writes a short value over where it
  is** (measured, taken). The map of these tables is in 64 parts, each a
  hash table of its own; a key was hashed once to choose the part and
  again by the part, and every put gave the old value's memory back and
  took memory for the new one. Now the hash that chooses the part is
  the one the part uses (still the keyed hash, so keys chosen to collide
  cannot pile up), and a value of up to 1,024 bytes is overwritten in
  its own bytes. A reader of such a value gets a copy, made under the
  part's lock, which is why longer values are still shared and replaced
  whole. On one laptop with the change above it in, writes sent 64 at a
  time went from 1,188,000–1,195,000 to 1,263,000–1,301,000 with
  32-byte values, and with two serving threads by 8 to 19% at 128
  bytes; at 512, 1,024 and 4,096 bytes, from clients that wait for each
  reply, and for reads at every length, the ranges of before and after
  overlap
  ([`bench/results/2026-11-26-laptop-plain-map/`](../bench/results/2026-11-26-laptop-plain-map/)).
  Before that change it gave nothing: the one thread that writes was
  not what the rate waited on.
- **Only the server's path answers first.** A put made with the
  command-line tool or the MCP tool is on disk when answered, whatever
  the table: there the caller waits anyway, and one promise fewer has to
  be explained.
- **If the disk refuses the held puts, the server stops and says why**,
  whether the timer's write found out or a commit that carried them.
  Memory then holds values no restart will bring back, and serving them
  would show a state that was never kept. Stopping loses exactly what
  the table says a failure may lose. Until it stops, no further put is
  answered.
- **A new subject's key is held with the put that needs it** (measured,
  taken). A subject's key was made durable before anything was sealed
  under it, so the first write to a new subject synced the key file,
  on a plain-async table too: a table that otherwise waits for no sync
  waited for one whenever a write brought a new subject, and data
  shaped as `session/<id>/field` brings one with every new id. The rule
  that matters is that no value is on disk under a key that is not, and
  a put answered early is not on disk. So its key is put in use and
  held like it, and written, with one write for all the keys held,
  before the record that carries the puts: every record the store
  writes, for any reason, writes the keys held first. A failure before
  that loses the keys and the puts together, which is what the table
  says a failure may lose; if the key file refuses them, the puts held
  are lost as when the log refuses them, and the server stops. Anything
  else in the group of writes, a commit or a put that waits, and its
  keys are durable first as before. On one laptop, whose sync is a
  full flush, writes with a subject for every key
  (`PLAIN_KEY=kv/__rand_int__/v bench/ab.sh <old> <new> 3 plain-async`,
  [`bench/results/2026-11-26-laptop-new-subjects/`](../bench/results/2026-11-26-laptop-new-subjects/)):
  690 a second to 39,300–40,000 from one client, 1,270 to
  124,800–129,600 from eight, 205,000–221,000 to 521,000–524,000 sent
  64 at a time. In a Linux container, where a sync is cheaper, a new
  subject cost a write two thirds of its rate from one client before
  this; after it is not measured there.
- **Checked by a simulation of its own** (see [Deterministic
  simulation](#deterministic-simulation)): over 10,000 seeds and 180,642
  restarts, 80,795 lost the last puts answered first and none lost
  anything else. The same run with values sealed and a subject for
  every key, and with writes to the key file made to fail: over 10,000
  seeds, 204,781 restarts and 23,773 failed writes of keys, the store
  opened again every time, which it does only if the key file holds
  every key the log uses, and no put answered early wrote the key
  file.
- **Not built**: declaring a table from a token-bound session, expiry,
  compaction while the server runs, and a way to move the server
  between in-place and copying maps as the load changes (a batch at
  night, a burst of writes), which is the direction this is meant to
  go.
- **Stop if** the release measurement shows a plain table's writes at
  less than one and a half times the history's from 64 clients, or less
  than three times when sent 64 at a time (the prototype gave 1.8 and
  4.5), or its simulation or the hijacked-agent tests fail.
- **Measured on 2026-11-17** on both release machines
  (`docs/comparison.md`, "Tables that keep no history"): 2.1 times the
  history's writes from 64 clients and 6.4 times sent 64 at a time on
  AWS, 1.7 and 5.9 times on Google Cloud; the simulation and the
  hijacked-agent tests pass. Beside Valkey a plain table is ahead from
  one and eight clients and 5 to 27% behind from more; a plain-async
  table is behind Valkey's `everysec` on every row of writes alone, by
  10 to 46%, and both are ahead of it once reads are mixed in.

## Compaction (being built)

A table that keeps no history is the kind most overwritten, and its log
holds every value it ever had: five million writes over a million keys
of a plain table were a 455 MB log that took 2.8 s to open again on the
release machine. Compaction makes what a restart reads, and what the
disk holds, follow the keys there are rather than the writes there were.

- **The log is cut, not rewritten.** Everything up to record N becomes
  one file, the base (`<log>.base-N`), and the log goes on in a new file
  whose header says it begins at record N with the chain over the
  records before it, the fields the header has held since 0.2 for this.
  Rewriting the log shorter was not taken: replicas and backups name
  places in it by record number and check them against the chain
  ([Replication](#replication-being-built), [Backup and
  restore](#backup-and-restore)), and a log that had lost records
  would be another log to all of them, for good. Cut instead, record N
  is record N before and after, and the chain over the first N is the
  one the new file's header carries.
- **The base keeps every record but the puts, and each key's last put.**
  Commits, branches, merges, rejections, tables and erasures stay as
  they were, each with the number it had in the log: a commit's id is
  worked out from its parent's, so a history cannot drop one without
  every later id changing, and an erasure is placed by its number.
  The puts to tables that keep no history, which are what grows, are
  replaced by the last put of each key, a removal included, so that
  which tables were ever written to is still known.
- **First, a store that is not open: `umbrachyx compact`.** Nothing
  writes while it runs, and nothing reads the log's bytes, as a backup
  does between writes.
- **The switch is safe at every step.** The base is written as
  `<log>.base-N.new`, synced and renamed into place; then the new log
  file, header only, is written beside the old one, synced and renamed
  over it, and the directory synced: that rename is the moment the
  store is compacted. A crash before it leaves the old log, which needs
  no base and opens as before; one after it, the new log and the base it
  names. A base no log names is removed on the next compaction.
- **What it does not change**: the frames of every record, the key
  file, and a log that has never been compacted, which opens as before.
  A log compacted can be opened only by a version that knows bases.
- **Replicas after it**: one that holds fewer than N records is refused
  with `COMPACTED N`, which says so, rather than being told the two logs
  diverged; it has to be made again. One that holds N or more goes on.
- **Backups copy the base** as `base-N` beside the copy of the log,
  before the manifest, so a finished backup always has the base its
  log begins after; checking and restoring check it against the copy's
  header (which log, how many records, the chain), and a restore moves
  the base into place before the log. The manifest's layout does not
  change: the copy of the log says in its header which base it needs.
  A place whose backup is from before a compaction is refused (`the
  store's log was compacted since`) and left as it was, still
  restorable: the store's log is no longer read record by record from
  where that backup ends. Back up to a new place after compacting.
- **Not in this step**: tables that keep their history, latest-value
  tables (written as commits), and retention per column
  ([below](#retention-per-column-not-built-yet)); compacting a server
  while it runs.
- **Stop if** a log of puts does not come out at least three times
  smaller after five overwrites of each key, or a crash test finds a
  step that leaves neither the old log nor the new one.
- **Measured on a laptop** (2026-12-18,
  [`bench/results/2026-12-18-laptop-compact/`](../bench/results/2026-12-18-laptop-compact/)):
  after five million puts over a million keys, the 455 MB log came to a
  base of 90 MB, five times smaller, and opening went from 2.6 to 2.8 s
  to 0.6 to 0.7 s. The compaction took 7 s. The crash tests stop the
  process before each rename and open what it left: the log as it was
  each time, and the same again once compaction runs to the end.

## Retention per column (not built yet)

Engines per table (above) cover keeping only the current value. The rest
of this section is about keeping some history but less than all of it.

The concept keeps every change of some columns, compacts others to one
entry per interval, and keeps only the current value of others. None of
that is built, for one reason: the log is the truth and is append-only,
so a value written to it stays in it. Keeping less history than the log
holds means writing a new log without the dropped changes and switching
to it (compaction), which touches the one part everything else rests on.

- **Until then, a column that must not keep its history can be erased.**
  A subject's values become unreadable without rewriting the log, which
  covers "this must be gone", though not "this takes too much space".
- **Compaction would come with its own crash tests**, like the log's: a
  kill at every step of writing the new log and switching to it must
  leave either the old log or the new one, and every acknowledged write
  that the policy keeps.
- **What a policy means across branches is open**: whether compacting a
  column on `main` also compacts it on a branch that has not merged yet.

## The landing page counts its views (Google Analytics)

The landing page (`site/`) loads Google Analytics 4 to count page views,
and nothing else: no custom events. It is the only way to tell whether
the page is found at all, and Search Console, which tells which searches
lead to it, is set up beside it.

- **Only the published site loads it.** The loader checks the host, so a
  copy opened from a clone, served locally or checked in CI sends
  nothing, and local measurements do not count as visits.
- **Each page says so**, in its footer: that it uses cookies, and how to
  opt out (refuse cookies, or Google's opt-out add-on).
- **The database is not touched by this.** Umbrachyx itself collects and
  sends no usage data; the only connections it opens are the ones it is
  told to (a follower to its primary).
- **Stop it** if the numbers are not looked at: a page that sets cookies
  for nothing is worse than one that sets none.
- **It is fetched after the page has loaded.** Fetched while the page
  was drawn, it held a phone's first paint back from about 1.1 s to
  2.6–3.4 s (Lighthouse performance 100 to 91–92); fetched once the page
  has loaded and the browser is idle, the paint is back to about 1.2 s
  and performance is 93–96, the rest being the tag's own work
  (`docs/lighthouse/`).
- **Not taken: fetching it only at the first scroll or tap.** It would
  bring performance back to 100, but a visit that ends without either
  would not be counted, and those are the visits that say the page is
  not working.
