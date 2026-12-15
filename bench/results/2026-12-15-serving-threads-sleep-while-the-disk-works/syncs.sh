#!/usr/bin/env bash
# Trial only (#68): how many writes each server puts behind one sync of
# its log, under SETs from clients that wait for each reply, log on the
# runner's disk. Counts the system calls over a fixed number of SETs.
# Synthetic keys and values only.
# Usage: bench/trial-syncs.sh <umbrachyx binary> <out dir>
set -uo pipefail
bin="$1"; out="$2"; mkdir -p "$out"
port=6396; value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; keys=1000000; sets=200000
events=syscalls:sys_enter_fdatasync,syscalls:sys_enter_fsync,syscalls:sys_enter_write,syscalls:sys_enter_pwrite64,syscalls:sys_enter_writev,syscalls:sys_enter_epoll_wait,syscalls:sys_enter_read,syscalls:sys_enter_recvfrom,syscalls:sys_enter_sendto,syscalls:sys_enter_futex,context-switches,task-clock

count() {
  local name="$1" pid="$2" clients="$3" round="$4" file
  file="$out/$name-c$clients-r$round.txt"
  perf stat -x, -e "$events" -p "$pid" -o "$file" &
  local stat=$!
  sleep 0.3
  valkey-benchmark -p "$port" -r "$keys" -n "$sets" -c "$clients" --csv SET "key:__rand_int__" "$value" >> "$out/rates.csv" 2>/dev/null
  kill -INT "$stat"; wait "$stat" 2>/dev/null
  echo "$name,c$clients,r$round" >> "$out/rates.csv"
}

rows() {
  local name="$1" pid="$2"
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "key:__rand_int__" "$value" >/dev/null 2>&1
  for round in 1 2; do
    for clients in 8 16 32 64 128; do count "$name" "$pid" "$clients" "$round"; done
  done
}

dir="$(mktemp -d)"; export UMBRACHYX_DB="$dir/log"
"$bin" branch bench --from main >/dev/null
"$bin" serve bench --port "$port" 2>/dev/null & server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
rows umbrachyx "$server"
kill "$server"; wait "$server" 2>/dev/null; rm -rf "$dir"

dir="$(mktemp -d)"
valkey-server --port "$port" --dir "$dir" --save '' --appendonly yes --appendfsync always >/dev/null 2>&1 & server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
rows valkey "$server"
valkey-cli -p "$port" shutdown nosave >/dev/null 2>&1; wait "$server" 2>/dev/null; rm -rf "$dir"
