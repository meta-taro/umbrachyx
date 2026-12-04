#!/usr/bin/env bash
# One client's durable SETs, four builds in turn, on the release machine.
set -euo pipefail
scratch=/mnt/nvme/bench
out="$HOME/umbrachyx-results/2026-12-04-aws-one-client-ab-state"
mkdir -p "$scratch" "$out"
sudo apt-get update -qq
sudo apt-get install -y -qq build-essential git pkg-config curl >/dev/null
[ -x "$HOME/.cargo/bin/rustup" ] || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
. "$HOME/.cargo/env"
[ -d "$scratch/repo" ] || git clone --quiet https://github.com/meta-taro/umbrachyx.git "$scratch/repo"
[ -x "$scratch/valkey/src/valkey-server" ] || {
  git clone --quiet --depth 1 --branch 9.1.3 https://github.com/valkey-io/valkey.git "$scratch/valkey"
  make -C "$scratch/valkey" -j"$(nproc)" BUILD_TLS=no >/dev/null
}
export PATH="$scratch/valkey/src:$PATH"
builds="0750e61 9367cb0 aeded7c c0c9de7"
for c in $builds; do
  [ -x "$scratch/b-$c" ] && continue
  git -C "$scratch/repo" worktree add --quiet "$scratch/$c" "$c"
  (cd "$scratch/$c" && cargo build --quiet --release -p umbrachyx)
  cp "$scratch/$c/target/release/umbrachyx" "$scratch/b-$c"
done
{
  lscpu | grep -E '^(Model name|CPU\(s\)|Thread|Core)'
  uname -r
  (cd "$scratch/c0c9de7" && rustc --version)
  valkey-server --version
} >"$out/machine.txt"
export TMPDIR="$scratch"
port=6390
echo 'round,build,fill_rps,one_client_set_rps,p50_ms,p99_ms' >"$out/one-client.csv"
for round in 1 2 3 4 5 6; do
  for c in $builds; do
    bin="$scratch/b-$c"
    dir="$(mktemp -d)"
    export UMBRACHYX_DB="$dir/log"
    "$bin" branch bench --from main >/dev/null
    "$bin" serve bench --port "$port" 2>/dev/null &
    server=$!
    until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
    fill="$(valkey-benchmark -p "$port" -t set -n 1000000 -r 1000000 -d 32 -c 50 -P 64 --csv 2>/dev/null | grep -v '"test"' | cut -d, -f2 | tr -d '"')"
    valkey-benchmark -p "$port" -t set -n 2000000 -r 1000000 -d 32 -c 50 -P 64 -q >/dev/null 2>&1; valkey-benchmark -p "$port" -t set -n 200000 -r 1000000 -d 32 -c 64 -q >/dev/null 2>&1; valkey-benchmark -p "$port" -t set -n 200000 -r 1000000 -d 32 -c 256 -q >/dev/null 2>&1
    one="$(valkey-benchmark -p "$port" -t set -n 100000 -r 1000000 -d 32 -c 1 --csv 2>/dev/null | grep -v '"test"' | cut -d, -f2,5,7 | tr -d '"')"
    echo "$round,$c,$fill,$one" >>"$out/one-client.csv"
    kill "$server"; wait "$server" 2>/dev/null || true
    rm -rf "$dir"
  done
done
echo done >"$out/done"
