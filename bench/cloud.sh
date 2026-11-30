#!/usr/bin/env bash
# Every benchmark and robustness test on a fresh Ubuntu 24.04 machine, for
# a release. Installs what it needs, builds Valkey from its release tag,
# downloads Dolt's release, installs Ubuntu's PostgreSQL, runs
# bench/umbrachyx.sh, bench/valkey.sh, bench/postgres.sh,
# bench/connections.sh, bench/memory.sh, bench/mixed.sh and the diff and load comparison
# with Dolt (the compare example and bench/dolt.sh, over
# a million records) several times, then the robustness tests, the
# restart (bench/restart.sh), a plain-async table beside Valkey's
# everysec in turn (bench/everysec.sh), the writes beside a backup
# (bench/backup.sh) and the server next to noisy neighbours
# (bench/colocated.sh), and writes
# everything with a description of the machine to
# ~/umbrachyx-results/<date>-<machine>/.
#
# The logs go to <scratch>, which should be on the machine's local NVMe
# disk rather than a network disk: what a sync costs decides most of the
# numbers.
#
# Usage: bench/cloud.sh <machine-name> <scratch> [runs]
set -euo pipefail

machine="$1"
scratch="$2"
runs="${3:-3}"
valkey_version=9.1.3
dolt_version=2.6.2
# A million records, as in the Dolt rows of docs/comparison.md; ten million
# would not leave both stores enough of a 16 GB machine.
dolt_records=1000000
repo="$(cd "$(dirname "$0")/.." && pwd)"
out="$HOME/umbrachyx-results/$(date -u +%F)-$machine"

# A mirror can answer 404 for a package right after an update; tried
# again with a fresh list, since a start that fails here costs the
# margin of a machine that deletes itself after three hours.
installed=
for _ in 1 2 3 4 5; do
  if sudo apt-get update -qq &&
    sudo apt-get install -y -qq --fix-missing build-essential git pkg-config curl postgresql stress-ng >/dev/null; then
    installed=yes
    break
  fi
  echo "cloud.sh: installing packages failed, trying again in 20 s" >&2
  sleep 20
done
if [ -z "$installed" ]; then
  echo "cloud.sh: the packages could not be installed; nothing was measured" >&2
  exit 1
fi
# bench/postgres.sh makes its own server on the scratch disk; the one the
# package starts would only take memory and processor time from the runs.
sudo systemctl disable --now postgresql >/dev/null 2>&1 || true
if ! command -v cargo >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
fi
export PATH="$HOME/.cargo/bin:$PATH"

valkey="$scratch/valkey"
if [ ! -x "$valkey/src/valkey-server" ]; then
  git clone --quiet --depth 1 --branch "$valkey_version" https://github.com/valkey-io/valkey.git "$valkey"
  make -C "$valkey" -j"$(nproc)" BUILD_TLS=no >/dev/null
fi
export PATH="$valkey/src:$PATH"

dolt_dir="$scratch/dolt-$dolt_version"
if [ ! -x "$dolt_dir/bin/dolt" ]; then
  case "$(uname -m)" in
    x86_64) dolt_arch=amd64 ;;
    aarch64) dolt_arch=arm64 ;;
    *) echo "no Dolt release for $(uname -m)" >&2; exit 1 ;;
  esac
  mkdir -p "$dolt_dir"
  curl -sSfL "https://github.com/dolthub/dolt/releases/download/v$dolt_version/dolt-linux-$dolt_arch.tar.gz" |
    tar -xz -C "$dolt_dir" --strip-components=1
fi
export PATH="$dolt_dir/bin:$PATH"

# The scripts and tests put their logs in the temporary directory.
export TMPDIR="$scratch/tmp"
mkdir -p "$TMPDIR" "$out"
ulimit -n 65536
cd "$repo"

{
  echo "machine: $machine"
  echo "commit: $(git rev-parse HEAD)"
  echo "date: $(date -u +%FT%TZ)"
  echo "scratch: $(df -h "$scratch" | tail -1)"
  grep PRETTY_NAME /etc/os-release
  uname -r
  lscpu | grep -E '^(Model name|CPU\(s\)|Thread|Core)'
  free -h | head -2
  rustup show active-toolchain
  valkey-server --version
  dolt version
  "$(ls -d /usr/lib/postgresql/*/bin | sort -V | tail -1)/postgres" --version
} >"$out/machine.txt"

# So that a look at the output a few minutes in tells a failed start
# from a slow one.
echo "cloud.sh: set up at $(date -u +%FT%TZ); measuring into $out" >&2

for run in $(seq 1 "$runs"); do
  mkdir -p "$out/run-$run"
  bench/umbrachyx.sh >"$out/run-$run/umbrachyx.csv"
  bench/valkey.sh >"$out/run-$run/valkey.csv"
  # The comparison added last: if it fails, its error is kept beside the
  # rows it did write and the rest of the run goes on.
  bench/postgres.sh >"$out/run-$run/postgres.csv" 2>"$out/run-$run/postgres.stderr.txt" || true
  bench/connections.sh >"$out/run-$run/connections.csv" 2>"$out/run-$run/connections.stderr.txt"
  bench/memory.sh >"$out/run-$run/memory.csv"
  bench/mixed.sh >"$out/run-$run/mixed.csv"
  rm -rf "$scratch/dolt-input"
  cargo run -q --release -p umbrachyx --example compare -- "$dolt_records" "$scratch/dolt-input" \
    >"$out/run-$run/compare.md"
  bench/dolt.sh "$scratch/dolt-input" >"$out/run-$run/dolt.csv"
done

{
  cargo test -q -p umbrachyx --release --test server_crash -- --ignored --nocapture
  cargo test -q -p umbrachyx --release --test server_failover -- --ignored --nocapture
  cargo test -q -p umbrachyx --test crash -- --ignored --nocapture
  cargo test -q -p umbrachyx --lib --release ten_thousand_seeds -- --ignored --nocapture
} >"$out/robustness.txt" 2>&1

# Once: how long a restart takes after five million writes.
bench/restart.sh >"$out/restart.csv" 2>"$out/restart.stderr.txt" || true

# A plain-async table and Valkey with appendfsync everysec in turn, each
# on a fresh server: the rows of the runs above again, seconds apart.
bench/everysec.sh >"$out/everysec.csv" 2>"$out/everysec.stderr.txt" || true

# What a server's own backup costs the clients that write meanwhile:
# three rounds with the backup beside the logs, then one with it on the
# disk the system runs on, which is another one. One, because the
# machine deletes itself three hours after it starts and the rest of
# this script takes over two of them.
bench/backup.sh >"$out/backup-same-disk.csv" 2>"$out/backup-same-disk.stderr.txt" || true
mkdir -p "$HOME/umbrachyx-backups"
bench/backup.sh "$HOME/umbrachyx-backups" 1 >"$out/backup-other-disk.csv" 2>"$out/backup-other-disk.stderr.txt" || true
rm -rf "$HOME/umbrachyx-backups"

# Last, so a neighbour left running by a failure cannot disturb a
# benchmark. A failure is kept in the file with what ran before it.
bench/colocated.sh "$scratch" >"$out/colocated.txt" 2>&1 || true

echo "$out"
