#!/usr/bin/env bash
# Trial only (#68): two builds of the server in turn, under SETs from
# clients that wait for each reply, log on the runner's disk, Valkey
# beside. Rate and the processor time over a fixed number of SETs.
# Synthetic keys and values only.
# Usage: bench/trial-ab.sh <before binary> <after binary> <out dir>
set -uo pipefail
before="$1"; after="$2"; out="$3"; mkdir -p "$out"
port=6396; value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; keys=1000000; sets=200000
events=context-switches,task-clock

count() {
  local name="$1" pid="$2" clients="$3" round="$4" file rate
  file="$out/$name-c$clients-r$round.txt"
  perf stat -x, -e "$events" -p "$pid" -o "$file" &
  local stat=$!
  sleep 0.3
  rate=$(valkey-benchmark -p "$port" -r "$keys" -n "$sets" -c "$clients" --csv SET "key:__rand_int__" "$value" 2>/dev/null | tail -1 | cut -d, -f2 | tr -d '"')
  kill -INT "$stat"; wait "$stat" 2>/dev/null
  echo "$name,$clients,$round,$rate" >> "$out/rates.csv"
}

rows() {
  local name="$1" pid="$2" round="$3"
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "key:__rand_int__" "$value" >/dev/null 2>&1
  for clients in 8 16 32 64 128 256; do count "$name" "$pid" "$clients" "$round"; done
}

server() {
  local name="$1" bin="$2" round="$3" dir
  dir="$(mktemp -d)"
  UMBRACHYX_DB="$dir/log" "$bin" branch bench --from main >/dev/null
  UMBRACHYX_DB="$dir/log" "$bin" serve bench --port "$port" 2>/dev/null & local pid=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  rows "$name" "$pid" "$round"
  kill "$pid"; wait "$pid" 2>/dev/null; rm -rf "$dir"
}

for round in 1 2 3; do
  if (( round % 2 )); then
    server before "$before" "$round"; server after "$after" "$round"
  else
    server after "$after" "$round"; server before "$before" "$round"
  fi
  dir="$(mktemp -d)"
  valkey-server --port "$port" --dir "$dir" --save '' --appendonly yes --appendfsync always >/dev/null 2>&1 & pid=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  rows valkey "$pid" "$round"
  valkey-cli -p "$port" shutdown nosave >/dev/null 2>&1; wait "$pid" 2>/dev/null; rm -rf "$dir"
done
