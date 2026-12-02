# A commit in fewer bytes

A commit kept the cells it wrote in two vectors, one for tables that
keep their history and one for latest-value tables. They are now one
boxed slice and where the second part starts. That takes 24 bytes off
a commit, from 264 to 232: with the two counts `Arc` keeps in front of
it, 248 bytes, which the allocator (jemalloc) serves from its 256-byte
class where 280 took one of 320. A one-key commit holds 64 bytes less.

## What ran

- Machine: an Apple M4 laptop; a Linux container under colima, 2
  processors, 4 GiB (Debian 12, kernel 6.8.0-117-generic, aarch64).
- Rust 1.99.1, Valkey 9.1.3 (`valkey-benchmark`).
- `after`: commit `6fca693` (develop). `smaller`: the change, on it.
- `rss.sh`: the `SET`s of `gets-after-writes.sh` (in
  `2026-12-01-cells-enter-the-tree-together/`), three and a half million
  and 600,000 more, then the server's resident size. Three rounds,
  `after` first in each. `rss.txt` is its output with the line cargo
  printed while building left out.
- `gets.txt`: `gets-after-writes.sh`, unchanged, two rounds.
- On the laptop itself, `cargo run --release --example memory_cost`
  (which counts the bytes asked of the allocator, not its classes).

## What it gave

| | develop | the change |
|---|---|---|
| resident KiB after the `SET`s | 2,448,416–2,458,140 | 2,228,812–2,241,616 |
| bytes asked for a one-key commit (`memory_cost`) | 755 | 723 |
| `GET`s sent 16 at a time after the writes, a second | 1,163,467–1,252,348 | 1,140,901–1,224,740 |
| the same after a restart | 1,218,027–1,243,008 | 1,147,447–1,250,000 |

- **8.8% less held, about 215 MB**: 61 bytes for each of the 3.6
  million commits, the 64 the classes give less what the allocator
  keeps aside. It is as much as before cells entered the tree together
  (2,229,532–2,230,252 KiB, in that change's folder, on another day's
  container).
- `memory_cost` counts 32 bytes less: the 24 of the commit and the 8 a
  vector kept for its capacity. The other 32 the allocator gave for the
  class are not counted there.
- The `GET` rows overlap. A `GET` does not read the commit.
