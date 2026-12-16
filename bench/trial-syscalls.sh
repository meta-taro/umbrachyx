#!/usr/bin/env bash
# Trial only (#68): which system calls each thread makes, how often and
# for how long, and each thread's processor time, under SETs from 64,
# 128 and 256 clients that wait for each reply; log on the runner's
# disk, Valkey beside. Synthetic keys and values only.
# Usage: bench/trial-syscalls.sh <umbrachyx binary> <out dir>
set -uo pipefail
bin="$1"; out="$2"; mkdir -p "$out"
port=6396; value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; keys=1000000

look() {
  local name="$1" pid="$2" clients="$3"
  valkey-benchmark -p "$port" -r "$keys" -n 3000000 -c "$clients" -q SET "key:__rand_int__" "$value" > "$out/$name-c$clients-rate.txt" 2>&1 &
  local bench=$!
  sleep 1
  perf stat --per-thread -e task-clock -p "$pid" -o "$out/$name-c$clients-threads.txt" -- sleep 3 >/dev/null 2>&1
  perf trace -s -p "$pid" -o "$out/$name-c$clients-trace.txt" -- sleep 3 >/dev/null 2>&1
  kill -INT "$bench"; wait "$bench" 2>/dev/null
}

each() {
  local name="$1" pid="$2"
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "key:__rand_int__" "$value" >/dev/null 2>&1
  for clients in 64 128 256; do look "$name" "$pid" "$clients"; done
}

dir="$(mktemp -d)"
UMBRACHYX_DB="$dir/log" "$bin" branch bench --from main >/dev/null
UMBRACHYX_DB="$dir/log" "$bin" serve bench --port "$port" 2>/dev/null & server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
each umbrachyx "$server"
kill "$server"; wait "$server" 2>/dev/null; rm -rf "$dir"

dir="$(mktemp -d)"
valkey-server --port "$port" --dir "$dir" --save '' --appendonly yes --appendfsync always >/dev/null 2>&1 & server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
each valkey "$server"
valkey-cli -p "$port" shutdown nosave >/dev/null 2>&1; wait "$server" 2>/dev/null; rm -rf "$dir"
