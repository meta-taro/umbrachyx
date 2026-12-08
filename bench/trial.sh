#!/usr/bin/env bash
# Trial only, not for merging (#68): where a table with history spends
# its time under many writers. For each row: the processor time of each
# of the server's threads over the row, and a `perf` profile of the row.
#
# Usage: bench/trial.sh <umbrachyx binary> <out dir>
set -euo pipefail

bin="$1"
out="$2"
port=6390
keys=1000000
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
mkdir -p "$out"
server=
dir=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; [ -n "$dir" ] && rm -rf "$dir"' EXIT

# Processor time (ticks) of each thread, by name, summed over threads of one name.
ticks() {
  for t in /proc/"$server"/task/*; do
    name="$(tr ' ' '_' < "$t/comm")"
    # After "pid (name) ", utime and stime are the 12th and 13th fields.
    rest="$(sed 's/.*) //' "$t/stat")"
    set -- $rest
    echo "$name,$((${12} + ${13}))"
  done | awk -F, '{a[$1]+=$2} END {for (k in a) print k "," a[k]}' | sort
}

start() {
  local engine="$1"
  dir="$(mktemp -d)"
  export UMBRACHYX_DB="$dir/log"
  if [ "$engine" != history ]; then
    "$bin" table kv "$engine" --who bench --why trial >/dev/null
  fi
  "$bin" branch bench --from main >/dev/null
  "$bin" serve bench --port "$port" 2>/dev/null &
  server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q \
    SET kv/bench/key:__rand_int__ "$value" >/dev/null 2>&1
}

stop() {
  kill "$server"
  wait "$server" 2>/dev/null || true
  server=
  rm -rf "$dir"
  dir=
}

row() {
  local name="$1"
  shift
  ticks > "$out/$name.before"
  local t0 t1
  t0="$(date +%s.%N)"
  perf record -F 1999 -g -o "$out/$name.data" -p "$server" 2>/dev/null &
  local rec=$!
  sleep 0.5
  valkey-benchmark -p "$port" -r "$keys" --csv "$@" 2>/dev/null | grep -v '"test"' > "$out/$name.csv"
  kill -INT "$rec"
  wait "$rec" 2>/dev/null || true
  t1="$(date +%s.%N)"
  ticks > "$out/$name.after"
  {
    echo "row,$name"
    echo "result,$(cat "$out/$name.csv")"
    echo "seconds,$(echo "$t1 - $t0" | bc)"
    echo "clock ticks a second,$(getconf CLK_TCK)"
    join -t, "$out/$name.before" "$out/$name.after" | awk -F, '{print "thread," $1 "," $3 - $2}'
  } > "$out/$name.threads"
  perf report -i "$out/$name.data" --no-children --sort comm,sym --percent-limit 0.5 \
    --stdio 2>/dev/null | grep -E '^ +[0-9]' > "$out/$name.flat" || true
  perf report -i "$out/$name.data" --children --sort comm,sym --percent-limit 2 \
    --stdio -g none 2>/dev/null | grep -E '^ +[0-9]' > "$out/$name.children" || true
  rm -f "$out/$name.data"
}

for round in 1 2; do
  for engine in history plain; do
    start "$engine"
    row "$engine-r$round-c8" -n 100000 -c 8 SET kv/bench/key:__rand_int__ "$value"
    row "$engine-r$round-c64" -n 300000 -c 64 SET kv/bench/key:__rand_int__ "$value"
    row "$engine-r$round-p64" -n 2000000 -c 50 -P 64 SET kv/bench/key:__rand_int__ "$value"
    row "$engine-r$round-get16" -n 3000000 -c 50 -P 16 GET kv/bench/key:__rand_int__
    stop
  done
done
