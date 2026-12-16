#!/usr/bin/env bash
# Trial only (#68): where each thread of the server spends its time under
# SETs from 64 and 128 clients that wait for each reply, and Valkey's under
# the same rows, on one machine. Synthetic keys and values only.
# Usage: bench/trial-serving-profile.sh <umbrachyx binary> <out dir>
set -uo pipefail
bin="$1"; out="$2"; mkdir -p "$out"
port=6396; value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; keys=1000000

profile() {
  local name="$1" pid="$2" clients="$3"
  perf record -q -F 4000 -g -p "$pid" -o "$out/$name-c$clients.data" -- sleep 4 >/dev/null 2>&1 &
  local rec=$!
  sleep 0.3
  valkey-benchmark -p "$port" -r "$keys" -n 2000000 -c "$clients" --csv SET "key:__rand_int__" "$value" > "$out/$name-c$clients-rate.csv" 2>/dev/null &
  local bench=$!
  wait "$rec"; kill "$bench" 2>/dev/null; wait "$bench" 2>/dev/null
  perf report -i "$out/$name-c$clients.data" --no-children --sort comm --stdio 2>/dev/null | grep -v '^#' | grep -v '^$' > "$out/$name-c$clients-threads.txt"
  perf report -i "$out/$name-c$clients.data" --no-children --sort comm,dso,symbol --stdio -g none --percent-limit 0.5 2>/dev/null | grep -v '^#' | grep -v '^$' > "$out/$name-c$clients-symbols.txt"
  perf report -i "$out/$name-c$clients.data" --children --sort symbol --stdio -g none --percent-limit 2 2>/dev/null | grep -v '^#' | grep -v '^$' > "$out/$name-c$clients-children.txt"
  rm -f "$out/$name-c$clients.data"
}

dir="$(mktemp -d)"; export UMBRACHYX_DB="$dir/log"
"$bin" branch bench --from main >/dev/null
"$bin" serve bench --port "$port" 2>/dev/null & server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "key:__rand_int__" "$value" >/dev/null 2>&1
profile umbrachyx "$server" 64
profile umbrachyx "$server" 128
kill "$server"; wait "$server" 2>/dev/null; rm -rf "$dir"

dir="$(mktemp -d)"
valkey-server --port "$port" --dir "$dir" --save '' --appendonly yes --appendfsync always >/dev/null 2>&1 & server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "key:__rand_int__" "$value" >/dev/null 2>&1
profile valkey "$server" 64
profile valkey "$server" 128
valkey-cli -p "$port" shutdown nosave >/dev/null 2>&1; wait "$server" 2>/dev/null; rm -rf "$dir"
