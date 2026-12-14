# Results of 2026-12-14: reads over the Redis protocol ask the token

Not a release run. A connection that sent `AUTH` is now answered what its
token may read, each key asked of the token, and one that did not reads
as before (`docs/decisions.md`, "The server"). Two things were measured,
before and after, in turn: whether a `GET` from a connection without
`AUTH` costs what it did, and what a `GET` costs a connection with it.

It was measured twice. The first time biscuit decided every read, and a
`GET` with `AUTH` cost nine times one without. Since then a read from a
token as `umbrachyx token issue` and `narrow` make it is decided from
what the token allows, taken out of it once, and the second measurement
is of that.

## Machine

A laptop: Apple M4, 10 processors, macOS 26.6.2, Rust 1.98.0; Valkey
9.1.3's `valkey-benchmark` as the client, on the same processors. The
server serves connections on four threads there. Synthetic data only.
The laptop was doing other work during every run, test suites and
builds among it, and more of it during the second measurement (its load
average was 5 to 8 then), so each side was measured in turn and every
row is kept. Rates are to be compared within a measurement, not between
the two.

The release machines were not measured.

## Files

`before` is `9383fb7`, where `AUTH` bound only writes.

| File | What |
|---|---|
| `ab.sh` | A server of each build in turn on a fresh log, a million keys written, then 2,000,000 `GET`s from 50 clients sending 16 at a time, twice from connections without `AUTH` (`get-open`) and twice from connections that sent `AUTH` with a token for those keys (`get-auth`) |
| `laptop-1.txt`, `laptop-3.txt` | `ab.sh 3 before after`, with `after` at `4d71719`: biscuit decides every read |
| `laptop-2.txt` | `ab.sh 3 after before`, the same builds |
| `fast-1.txt`, `fast-3.txt`, `fast-4.txt`, `fast-6.txt` | `ab.sh 3 before after`, with `after` the commit that adds these files: a read is decided from the token's scope |
| `fast-2.txt`, `fast-5.txt` | `ab.sh 3 after before`, the same builds |

## What it says

`GET`s a second, the median of the rows of each kind and the lowest and
highest.

**A read decided from the token's scope** (`fast-*.txt`, 36 rows of each
kind):

| | before | after |
|---|---|---|
| without `AUTH` | 1,541,000 (609,000 to 1,866,000) | 1,642,000 (566,000 to 1,992,000) |
| with `AUTH` | 1,518,000 (714,000 to 1,892,000) | 1,536,000 (1,157,000 to 1,874,000) |

A `GET` with `AUTH` is answered at the rate of one without, as far as
this machine can tell: the after medians are 6% apart and each row moves
by several times that. `before` did not ask the token about a read at
all, and its two rows are as far apart as its rows are from `after`'s.
The token used is one `umbrachyx token issue` made. A token that holds
what `issue` and `narrow` do not write is still decided by biscuit for
every read, at the cost below.

**Every read decided by biscuit** (`laptop-*.txt`, 18 rows of each
kind):

| | before | after at `4d71719` |
|---|---|---|
| without `AUTH` | 2,020,000 (1,477,000 to 2,083,000) | 1,993,000 (1,508,000 to 2,051,000) |
| with `AUTH` | 1,980,000 (1,477,000 to 2,073,000) | 222,000 (212,000 to 245,000) |

Without `AUTH` the two medians are 1.3% apart, inside what either build
moves between rows: rows of both fell to about 1.5 million while the
machine did other work. The first `get-open` row of each server, the
one measured before any `get-auth` row, has medians of 2,038,000 and
2,022,000.

With `AUTH`, 222,000 a second from four serving threads is 18 µs of a
thread's time for each `GET`, which is what a check by biscuit takes
(`docs/decisions.md`, "Capability tokens", "What it costs"). The same
check is made for every authenticated `SET`.
