# Results of 2026-12-14: reads over the Redis protocol ask the token

Not a release run. A connection that sent `AUTH` is now answered what its
token may read, each key asked of the token, and one that did not reads
as before (`docs/decisions.md`, "The server"). Two things were measured,
before and after, in turn: whether a `GET` from a connection without
`AUTH` costs what it did, and what a `GET` costs a connection with it.

## Machine

A laptop: Apple M4, 10 processors, macOS 26.6.2, Rust 1.98.0; Valkey
9.1.3's `valkey-benchmark` as the client, on the same processors. The
server serves connections on four threads there. Synthetic data only.
The laptop was doing other work during all three runs, a test suite
among it, so each side was measured in turn and every row is kept.

The release machines were not measured.

## Files

`before` is `9383fb7`. `after` is the change, the commit that adds this
folder.

| File | What |
|---|---|
| `ab.sh` | A server of each build in turn on a fresh log, a million keys written, then 2,000,000 `GET`s from 50 clients sending 16 at a time, twice from connections without `AUTH` (`get-open`) and twice from connections that sent `AUTH` with a token for those keys (`get-auth`) |
| `laptop-1.txt` | `ab.sh 3 before after` |
| `laptop-2.txt` | `ab.sh 3 after before` |
| `laptop-3.txt` | `ab.sh 3 before after` |

## What it says

`GET`s a second, the median of the 18 rows of each kind and the lowest
and highest:

| | before | after |
|---|---|---|
| without `AUTH` | 2,020,000 (1,477,000 to 2,083,000) | 1,993,000 (1,508,000 to 2,051,000) |
| with `AUTH` | 1,980,000 (1,477,000 to 2,073,000) | 222,000 (212,000 to 245,000) |

**Without `AUTH`** the two medians are 1.3% apart, inside what either
build moves between rows: rows of both fell to about 1.5 million while
the machine did other work. The first `get-open` row of each server,
the one measured before any `get-auth` row, has medians of 2,038,000
and 2,022,000.

**With `AUTH`** a `GET` used to be answered without asking the token and
now costs one check of it: 222,000 a second from four serving threads is
18 µs of a thread's time for each, which is what a check takes
(`docs/decisions.md`, "Capability tokens", "What it costs"). The same
check has been made for every authenticated `SET` since `AUTH` was
added.
