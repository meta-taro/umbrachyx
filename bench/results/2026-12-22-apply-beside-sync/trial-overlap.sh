#!/usr/bin/env bash
# Trial only, not for merging (#68): two builds measured in turn on one
# machine, on a table with history: SET from 8, 64 and 256 clients, from
# 50 clients sending 64 at a time, and GET from one client while 50
# others keep sending SETs. Each round starts each build on a fresh log
# and fills a million keys first.
#
# Usage: bench/trial-overlap.sh <old binary> <new binary> [rounds]
set -euo pipefail

old="$1"
new="$2"
rounds="${3:-5}"
port=6390
keys=1000000
server=
writers=
dir=
trap '[ -n "$writers" ] && kill "$writers" 2>/dev/null; [ -n "$server" ] && kill "$server" 2>/dev/null; [ -n "$dir" ] && rm -rf "$dir"' EXIT

reap() {
  kill "$1"
  wait "$1" 2>/dev/null || true
}

row() {
  local round="$1" side="$2" label="$3"
  shift 3
  valkey-benchmark -p "$port" -r "$keys" -d 32 --csv "$@" 2>/dev/null | grep -v '"test"' |
    python3 -c 'import csv, sys
for r in csv.reader(sys.stdin):
    print(",".join([sys.argv[1], sys.argv[2], "\"" + sys.argv[3] + "\"", r[0], r[1], r[4], r[6]]))' "$round" "$side" "$label"
}

echo 'round,side,row,test,rps,p50_latency_ms,p99_latency_ms'
for round in $(seq 1 "$rounds"); do
  for side in old new; do
    bin="$old"
    [ "$side" = new ] && bin="$new"
    dir="$(mktemp -d)"
    export UMBRACHYX_DB="$dir/log"
    "$bin" branch bench --from main >/dev/null
    "$bin" serve bench --port "$port" 2>/dev/null &
    server=$!
    until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
    valkey-benchmark -p "$port" -t set -n "$keys" -r "$keys" -d 32 -c 50 -P 64 -q >/dev/null 2>&1
    row "$round" "$side" "8 clients" -t set -n 100000 -c 8
    row "$round" "$side" "64 clients" -t set -n 200000 -c 64
    row "$round" "$side" "256 clients" -t set -n 200000 -c 256
    row "$round" "$side" "50 clients, 64 at a time" -t set -n 2000000 -c 50 -P 64
    valkey-benchmark -p "$port" -t set -n 100000000 -r "$keys" -d 32 -c 50 -q >/dev/null 2>&1 &
    writers=$!
    sleep 1
    row "$round" "$side" "GET while 50 clients SET" -t get -n 200000 -c 1
    reap "$writers"
    writers=
    reap "$server"
    server=
    rm -rf "$dir"
    dir=
  done
done
