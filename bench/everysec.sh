#!/usr/bin/env bash
# Writes that are answered before they are on disk, beside the server
# that promises the same: SETs of 32-byte values to a `plain-async`
# table of Umbrachyx (answered at once, on disk within a second) and to
# Valkey with `appendfsync everysec`, in turn, each on a fresh server
# and a fresh log every round. Over a space of 1,000,000 keys filled
# first: from 8, 64 and 256 clients and from one, each waiting for its
# reply; from 50 clients sending 64 at a time; then GETs from 50 clients
# sending 16 at a time.
#
# bench/umbrachyx.sh and bench/valkey.sh have these rows too, each among
# the others of its server and minutes apart. Here the two servers are
# measured within seconds of each other and every row starts from the
# same state, which is what a row that differs by a few percent needs.
#
# Each row says the commands a second, the median, the 99th percentile
# and the slowest in milliseconds, and how much of one processor the
# client used: at 0.9 and more of one, the row measures the client,
# which runs on one thread.
#
# Usage: bench/everysec.sh [rounds]
set -euo pipefail

rounds="${1:-3}"
port=6390
keys=1000000
branch=bench
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
dir="$(mktemp -d)"
server=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; rm -rf "$dir"' EXIT

cargo build --quiet --release -p umbrachyx
bin="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/release/umbrachyx"

row() { # server clients requests args...
  local name="$1" clients="$2" requests="$3" numbers
  shift 3
  # The processor time is the whole pipeline's: all but the client's is
  # too little to show.
  local TIMEFORMAT='%U %S %R'
  { time valkey-benchmark -p "$port" -r "$keys" -n "$requests" --csv "$@" 2>/dev/null |
    grep -v '"test"' | cut -d, -f2,5,7,8 | tr -d '"' >"$dir/numbers"; } 2>"$dir/time"
  numbers="$(cat "$dir/numbers")"
  echo "\"$name\",\"$clients\",$numbers,$(awk '{printf "%.2f", ($1 + $2) / $3}' "$dir/time")"
}

one() { # server
  local name="$1" key store
  store="$(mktemp -d "$dir/store.XXXXXX")"
  if [ "$name" = "valkey, appendfsync everysec" ]; then
    valkey-server --port "$port" --dir "$store" --save '' --appendonly yes --appendfsync everysec \
      >/dev/null 2>&1 &
    key=key:__rand_int__
  else
    export UMBRACHYX_DB="$store/log"
    "$bin" table kv plain-async --who bench --why "bench/everysec.sh" >/dev/null
    "$bin" branch "$branch" --from main >/dev/null
    "$bin" serve "$branch" --port "$port" 2>"$store/serve.log" &
    key=kv/bench/key:__rand_int__
  fi
  server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "$key" "$value" >/dev/null 2>&1
  row "$name" "8 clients, SET" 300000 -c 8 SET "$key" "$value"
  row "$name" "64 clients, SET" 500000 -c 64 SET "$key" "$value"
  row "$name" "256 clients, SET" 500000 -c 256 SET "$key" "$value"
  row "$name" "1 client, SET" 100000 -c 1 SET "$key" "$value"
  row "$name" "50 clients, 64 at a time, SET" 2000000 -c 50 -P 64 SET "$key" "$value"
  row "$name" "50 clients, 16 at a time, GET" 2000000 -c 50 -P 16 GET "$key"
  kill "$server"
  wait "$server" 2>/dev/null || true
  server=
  rm -rf "$store"
}

echo '"server","row","per_second","p50_ms","p99_ms","max_ms","client_processors"'
for _ in $(seq "$rounds"); do
  one "valkey, appendfsync everysec"
  one "umbrachyx, plain-async table, synced within 1 s"
done
