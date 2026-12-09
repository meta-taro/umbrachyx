#!/usr/bin/env bash
# Writes to a table that keeps its history, 50 clients sending 64 at a
# time: each build in turn on a fresh log, a million keys written first,
# then two million writes timed, with the processor time the server and
# its two serial threads took over them (clock ticks, from /proc).
#
# With SCAN set, 600,000 more writes are sent and 200 `SCAN 0 COUNT 10`
# timed meanwhile: the average, the 95th and the 99th percentile, in
# milliseconds.
#
# Usage: ab.sh <rounds> <umbrachyx binary>...
set -euo pipefail

rounds="$1"
shift
port=6391
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx

# The processor time of the thread named <name> in process <pid>.
ticks() {
  local task
  for task in "/proc/$1/task"/*; do
    if [ "$(cat "$task/comm")" = "$2" ]; then
      awk '{print $14 + $15}' "$task/stat"
      return
    fi
  done
  echo 0
}

sets() {
  valkey-benchmark -p "$port" -n "$1" -r 1000000 -c 50 -P 64 "${@:2}" \
    SET kv/bench/key:__rand_int__ "$value"
}

for round in $(seq "$rounds"); do
  for bin in "$@"; do
    dir="$(mktemp -d)"
    export UMBRACHYX_DB="$dir/log"
    "$bin" branch bench --from main >/dev/null
    "$bin" serve bench --port "$port" 2>/dev/null &
    server=$!
    until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
    sets 1000000 -q >/dev/null 2>&1
    writer=$(ticks "$server" "resp commits")
    tree=$(ticks "$server" "umbrachyx-tree")
    all=$(awk '{print $14 + $15}' "/proc/$server/stat")
    rate="$(sets 2000000 --csv 2>/dev/null | tail -1 | cut -d, -f2 | tr -d '"')"
    writer=$(($(ticks "$server" "resp commits") - writer))
    tree=$(($(ticks "$server" "umbrachyx-tree") - tree))
    all=$(($(awk '{print $14 + $15}' "/proc/$server/stat") - all))
    scan=
    if [ -n "${SCAN:-}" ]; then
      sets 600000 -q >/dev/null 2>&1 &
      load=$!
      sleep 0.3
      scan=",scan_ms=$(valkey-benchmark -p "$port" -n 200 -c 1 --csv SCAN 0 COUNT 10 2>/dev/null |
        tail -1 | cut -d, -f3,6,7 | tr -d '"')"
      wait "$load" || true
    fi
    echo "$round,$(basename "$bin"),sets=$rate,writer_ticks=$writer,tree_ticks=$tree,server_ticks=$all$scan"
    kill "$server"
    wait "$server" 2>/dev/null || true
    rm -rf "$dir"
  done
done
