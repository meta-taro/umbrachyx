#!/usr/bin/env bash
# Trial only (#68): SETs from clients that wait for each reply, log on the
# runner's disk, with the serving threads looking for work in other ways
# and the writer gathering more behind each sync. Valkey beside. Counts
# the syncs and the processor time over a fixed number of SETs.
# Synthetic keys and values only.
# Usage: bench/trial-gather.sh <umbrachyx binary> <out dir>
set -uo pipefail
bin="$1"; out="$2"; mkdir -p "$out"
port=6396; value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; keys=1000000; sets=200000
events=syscalls:sys_enter_fdatasync,syscalls:sys_enter_fsync,syscalls:sys_enter_epoll_wait,context-switches,task-clock
variants=(base sleep below1 below8 below32)

env_of() {
  case "$1" in
    base) echo "" ;;
    sleep) echo "UMBRACHYX_TRIAL_STAY_AWAKE_US=0" ;;
    yield) echo "UMBRACHYX_TRIAL_YIELD=1" ;;
    below1) echo "UMBRACHYX_TRIAL_SPIN_IF_AWAITING_BELOW=1" ;;
    below8) echo "UMBRACHYX_TRIAL_SPIN_IF_AWAITING_BELOW=8" ;;
    below32) echo "UMBRACHYX_TRIAL_SPIN_IF_AWAITING_BELOW=32" ;;
  esac
}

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
  for clients in 8 16 64 128; do count "$name" "$pid" "$clients" "$round"; done
}

for round in 1 2; do
  for variant in "${variants[@]}"; do
    dir="$(mktemp -d)"
    env $(env_of "$variant") UMBRACHYX_DB="$dir/log" "$bin" branch bench --from main >/dev/null
    env $(env_of "$variant") UMBRACHYX_DB="$dir/log" "$bin" serve bench --port "$port" 2>/dev/null & server=$!
    until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
    rows "$variant" "$server" "$round"
    kill "$server"; wait "$server" 2>/dev/null; rm -rf "$dir"
  done
  dir="$(mktemp -d)"
  valkey-server --port "$port" --dir "$dir" --save '' --appendonly yes --appendfsync always >/dev/null 2>&1 & server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  rows valkey "$server" "$round"
  valkey-cli -p "$port" shutdown nosave >/dev/null 2>&1; wait "$server" 2>/dev/null; rm -rf "$dir"
done
