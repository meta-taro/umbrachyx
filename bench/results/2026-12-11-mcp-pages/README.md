# Results of 2026-12-11: `history` and `diff` over MCP answer a page at a time

Not a release run. An agent holds everything a tool answers as context,
and the MCP `history` and `diff` tools answered with every change at
once. They now answer with a page (50 rows unless the call gives
`limit`, 200 at most, and no more than about 64 KiB) and a `next` to
send back as `after` for the page that follows (`docs/agents.md`).

## What ran

- Machine: an Apple M4 laptop, macOS 26.6.2, Rust 1.98.0. It was running
  other builds and their tests throughout (load average 9 to 19), so the
  two builds took turns, three rounds, and the times are given as the
  range over the rounds. The sizes are the same in every round.
- `develop.txt`: `develop` at `51c064c`. `paged.txt`: the commit this
  folder came in with.
- `cargo run --release -p umbrachyx --example mcp_paging`, the same
  example on both builds. It writes 100,000 commits to one key on `main`
  and 100,000 other keys, changes every one of those keys on a branch,
  then calls the tools through an MCP session as an agent would, with a
  token that reads every key: `history` of the key, and `diff` from
  `main` to the branch, without a limit. Where the answer has a `next`
  it follows it to the last page. Synthetic data only.

## What it gave

| | `develop` | paged |
|---|---|---|
| `history`, first answer, bytes | 14,288,942 | 7,291 |
| `history`, first answer, ms | 227–741 | 0.22–0.66 |
| `history`, answers to read all 100,000 changes | 1 | 2,000 |
| `history`, a later answer, ms (median of the 2,000) | | 2.8–19.8 |
| `history`, the last answer, ms | | 6.2–39.2 |
| `diff`, first answer, bytes | 7,677,840 | 3,779 |
| `diff`, first answer, ms | 1,642–4,676 | 30–86 |
| `diff`, answers to read all 100,000 keys | 1 | 2,000 |
| `diff`, largest answer, bytes | 7,677,840 | 4,099 |
| `diff`, a later answer, ms (median of the 2,000) | | 32–40 |

- The first answer no longer grows with the history or the diff.
- Reading everything costs more than it did, in all: 14.6 MB against
  14.3 MB for the history and 8.2 MB against 7.7 MB for the diff, since
  each page repeats its frame, and the diff is worked out again for
  every page, about 30 ms for 100,000 keys, where one answer worked it
  out once. An agent that wants all of a diff this large pays that; one
  that reads the first pages does not.
- A later page of a history takes longer the further back it is: the
  store walks the key's changes from the newest to find the commit the
  cursor names, which is what shows the commit to be on that branch.
  The page 100,000 changes back took 6 to 39 ms.
- One round of an earlier attempt stopped with the token refused as not
  valid while `develop` answered the whole diff: deciding one request
  passed the 50 ms the authorizer allows, on a laptop this loaded. That
  limit is older than this change and is not touched by it.
