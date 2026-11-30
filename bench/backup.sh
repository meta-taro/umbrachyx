#!/usr/bin/env bash
# What a server's own backup costs the clients that write meanwhile:
# SETs of 32-byte values over a space of 1,000,000 keys filled first,
# from 8, 64 and 256 clients and from 50 clients sending 64 at a time,
# to a server started without a backup and to one started with
# `--backup-to <backup-dir> --backup-every 1`, in turn, on a fresh log
# each time. Once with the keys in a table that keeps its history (every
# SET on disk before its answer) and once in a `plain-async` table
# (answered at once, on disk within a second).
#
# Each row says the writes a second, the median, the 99th percentile
# and the slowest in milliseconds, and for a server that backs up, what
# it answered to `backup --status` after the row: a row during which no
# backup ran to its end measured nothing.
#
# With <backup-dir> on the disk the logs are on (the default, under the
# temporary directory), a backup competes with the log for that disk;
# name a directory on another disk to measure it apart.
#
# Usage: bench/backup.sh [backup-dir] [rounds] [requests]
set -euo pipefail

backups="${1:-}"
rounds="${2:-3}"
# For a row from clients that wait for each reply to a table with a
# history; the other rows are faster and send more, so that every row
# lasts several backups.
requests="${3:-300000}"
port=6390
keys=1000000
branch=bench
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
dir="$(mktemp -d)"
[ -n "$backups" ] || backups="$dir/backups"
mkdir -p "$backups"
server=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; rm -rf "$dir"' EXIT

cargo build --quiet --release -p umbrachyx
bin="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/release/umbrachyx"

row() { # label backup clients-label requests args...
  local label="$1" backup="$2" clients="$3" count="$4" numbers status=
  shift 4
  numbers="$(valkey-benchmark -p "$port" -r "$keys" -n "$count" --csv "$@" 2>/dev/null |
    grep -v '"test"' | cut -d, -f2,5,7,8 | tr -d '"')"
  if [ "$backup" = yes ]; then
    status="$("$bin" backup --status --port "$port" 2>&1 | tr '\n' ' ' | tr -d '"' | tr ',' ';' || true)"
  fi
  echo "\"$label\",\"$backup\",\"$clients\",$numbers,\"$status\""
}

one() { # label engine backup faster
  local label="$1" engine="$2" backup="$3" faster="$4" prefix=key: place store
  store="$(mktemp -d "$dir/store.XXXXXX")"
  export UMBRACHYX_DB="$store/log"
  if [ -n "$engine" ]; then
    "$bin" table kv "$engine" --who bench --why "bench/backup.sh" >/dev/null
    prefix=kv/bench/key:
  fi
  "$bin" branch "$branch" --from main >/dev/null
  if [ "$backup" = yes ]; then
    place="$(mktemp -d "$backups/backup.XXXXXX")"
    "$bin" serve "$branch" --port "$port" --backup-to "$place/kept" --backup-every 1 2>"$dir/serve.log" &
  else
    place=
    "$bin" serve "$branch" --port "$port" 2>"$dir/serve.log" &
  fi
  server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q \
    SET "${prefix}__rand_int__" "$value" >/dev/null 2>&1
  # The fill's own backup and sync are not what the rows measure.
  sleep 2
  local key="${prefix}__rand_int__"
  row "$label" "$backup" "8 clients" "$((requests * faster))" -c 8 SET "$key" "$value"
  row "$label" "$backup" "64 clients" "$((requests * faster))" -c 64 SET "$key" "$value"
  row "$label" "$backup" "256 clients" "$((requests * faster))" -c 256 SET "$key" "$value"
  row "$label" "$backup" "50 clients, 64 at a time" "$((requests * faster * 4))" -c 50 -P 64 SET "$key" "$value"
  kill "$server"
  wait "$server" 2>/dev/null || true
  server=
  rm -rf "$store"
  [ -z "$place" ] || rm -rf "$place"
}

echo '"server","backs_up","clients","writes_per_second","p50_ms","p99_ms","max_ms","backup_status_after_the_row"'
for _ in $(seq "$rounds"); do
  one "umbrachyx, history, every commit synced" "" no 1
  one "umbrachyx, history, every commit synced" "" yes 1
  one "umbrachyx, plain-async table, synced within 1 s" plain-async no 3
  one "umbrachyx, plain-async table, synced within 1 s" plain-async yes 3
done
