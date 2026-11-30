# Results of 2026-11-30: a tag's own setup, done once a key

Not a release run. Sealing a value (AES-SIV, `store/siv.rs`) takes two
CMAC tags, and the `cmac` crate encrypts a block of zeros inside each
for the two blocks its last step adds. The change writes CMAC out over
the block cipher and keeps those two blocks with the key. Measured
before and after, in turn, on a laptop and on a CI runner.

## Machines

- `laptop.txt`: Apple M4, 32 GiB, macOS 26.6.2, Rust 1.98.0.
- `ci-runner-*`: a shared runner of this repository's CI, four virtual
  CPUs (AMD EPYC 9V45), Ubuntu; Valkey 9.1.3's `valkey-benchmark` as
  the client of the server rows, on the server's machine. Synthetic
  data only.

## Files

| File | What | Code |
|---|---|---|
| `laptop.txt` | `cargo test --release -p umbrachyx --lib what_sealing_costs -- --ignored --nocapture`, before and after in turn, three times | `471d69b` and the change |
| `ci-runner-seal.txt` | The same on the runner (`old` is before) | `480ac2b` and the change |
| `ci-runner-ab.csv` | `bench/ab.sh old new 4`: both servers in turn, four rounds | the same |

In the first two files a line is one value length and one operation:
nanoseconds for one value with `aes-siv` 0.8.0, which did not change,
and with the store's own.

## What it says

Nanoseconds for one value, lowest to highest of three runs:

| Value | Operation | Laptop, before | Laptop, after | Runner, before | Runner, after |
|---|---|---|---|---|---|
| 32 bytes | seal | 56 to 57 | 44 to 45 | 95 to 97 | 76 to 79 |
| 32 bytes | open | 69 to 72 | 57 to 58 | 109 to 111 | 93 to 94 |
| 256 bytes | seal | 186 to 193 | 177 to 180 | 294 to 296 | 276 to 282 |
| 256 bytes | open | 186 to 191 | 185 to 192 | 298 to 333 | 286 to 288 |
| 4,096 bytes | seal | 2,350 to 2,633 | 2,478 to 2,540 | 3,973 to 4,070 | 4,010 to 4,068 |
| 4,096 bytes | open | 2,365 to 2,461 | 2,491 to 2,521 | 3,979 to 4,031 | 3,993 to 4,142 |

- **A short value is sealed and opened in about a fifth less time** on
  both machines: two block encryptions fewer of eight.
- **A value of 4,096 bytes is about 5% slower on the laptop**, sealing
  and opening, and on the runner the same sealing and up to 3% slower
  opening. Why was not found: taking every block in one call of the
  cipher, as `cmac` does, and keeping the chained block out of memory
  between blocks changed nothing.

The server's rows (`ci-runner-ab.csv`, medians of four rounds, a
second): `GET`s from 50 clients sending 16 at a time 1,112,100 before
and 1,139,601 after, ahead in three rounds of four; durable writes
with a history 2% to 7% more, ahead in three or four rounds of four;
writes to a plain-async table 0.5% to 4.7% fewer, ahead in one or two
rounds of four. On this runner a row varies by more than that between
rounds, so the file shows no change it can be held to either way; what
the cipher takes for one value is the measurement.
