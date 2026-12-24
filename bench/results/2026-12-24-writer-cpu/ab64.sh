#!/usr/bin/env bash
# Two server builds in turn on the row of 50 clients sending 64 SETs at a
# time to a table with history, every write synced (as bench/umbrachyx.sh
# runs it), each round on a fresh log filled with a million keys. Besides
# the rate, it prints the CPU time per SET of the thread that writes (the
# last thread the server starts), of the thread that puts cells into the
# trees (the second), and of the whole process, read from `ps -M` before
# and after the measured run: macOS only.
#
# Usage: ab64.sh <old-binary> <new-binary> [rounds]
set -euo pipefail
a="$1"
b="$2"
rounds="${3:-3}"
port=6391
keys=1000000
n=2000000
server=
dir=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; [ -n "$dir" ] && rm -rf "$dir"' EXIT

# CPU seconds (system + user) of each thread, one line per thread. The
# first thread's line has the PID and TT columns; the others do not.
threads() {
  ps -M -p "$1" | awk '
    NR == 1 { for (i = 1; i <= NF; i++) { if ($i == "STIME") st = i; if ($i == "UTIME") ut = i }; next }
    { off = (NR == 2) ? 0 : -2; split($(st + off), s, ":"); split($(ut + off), u, ":")
      print s[1] * 60 + s[2] + u[1] * 60 + u[2] }'
}

one() {
  local side="$1" bin="$2" rps
  dir="$(mktemp -d)"
  export UMBRACHYX_DB="$dir/log"
  "$bin" branch bench --from main >/dev/null
  "$bin" serve bench --port "$port" 2>/dev/null &
  server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -t set -n "$keys" -r "$keys" -d 32 -c 50 -P 64 -q >/dev/null 2>&1
  threads "$server" >"$dir/before"
  rps=$(valkey-benchmark -p "$port" -t set -n "$n" -r "$keys" -d 32 -c 50 -P 64 --csv 2>/dev/null |
    grep -v '"test"' | cut -d, -f2 | tr -d '"')
  threads "$server" >"$dir/after"
  paste "$dir/before" "$dir/after" | awk -v n="$n" -v side="$side" -v rps="$rps" '
    { d = $2 - $1; t += d; if (NR == 2) tree = d; last = d }
    END { printf "%s,%s,%.0f,%.0f,%.0f\n", side, rps, last * 1e9 / n, tree * 1e9 / n, t * 1e9 / n }'
  kill "$server"
  wait "$server" 2>/dev/null || true
  server=
  rm -rf "$dir"
  dir=
}

echo "side,rps,writer_ns_per_set,tree_ns_per_set,process_ns_per_set"
for r in $(seq "$rounds"); do
  if [ $((r % 2)) -eq 1 ]; then
    one A "$a"
    one B "$b"
  else
    one B "$b"
    one A "$a"
  fi
done
