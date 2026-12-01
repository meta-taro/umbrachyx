#!/usr/bin/env bash
# Trial only: the development branch and the change with several
# thresholds, each on a fresh log in turn.
# Usage: bench/trial.sh <old-checkout> <new-checkout> [rounds]
set -euo pipefail
old="$1/target/release/umbrachyx"
new="$2/target/release/umbrachyx"
rounds="${3:-3}"
port=6390
server=
dir=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; [ -n "$dir" ] && rm -rf "$dir"' EXIT

row() {
  local side="$1" label="$2"
  shift 2
  valkey-benchmark -p "$port" -r 1000000 -d 32 --csv "$@" 2>/dev/null | grep -v '"test"' |
    python3 -c 'import csv, sys
for r in csv.reader(sys.stdin):
    print(",".join([sys.argv[1], "\"" + sys.argv[2] + "\"", r[0], r[1], r[4], r[6], r[7]]))' "$side" "$label"
}

rows() {
  local side="$1" bin="$2"
  dir="$(mktemp -d)"
  export UMBRACHYX_DB="$dir/log"
  "$bin" branch bench --from main >/dev/null
  "$bin" serve bench --port "$port" 2>/dev/null &
  server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -n 1000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
  row "$side" "64 clients" -t set -n 200000 -c 64
  row "$side" "256 clients" -t set -n 200000 -c 256
  row "$side" "8 clients" -t set -n 50000 -c 8
  row "$side" "50 clients, 64 at a time" -t set -n 2000000 -c 50 -P 64
  row "$side" "50 clients, 16 at a time" -t get -n 2000000 -c 50 -P 16
  kill "$server"
  wait "$server" 2>/dev/null || true
  server=
  rm -rf "$dir"
  dir=
}

echo "side,clients,test,rps,p50_latency_ms,p99_latency_ms,max_latency_ms"
for _ in $(seq "$rounds"); do
  rows develop "$old"
  rows "new" "$new"
  UMBRA_ENTER_HERE=1024 rows "new, 1024 here" "$new"
  UMBRA_ENTER_HERE=0 rows "new, none here" "$new"
  UMBRA_ENTER_HERE=1000000000 UMBRA_ENTER_TOGETHER=1000000000 rows "new, all here" "$new"
done
