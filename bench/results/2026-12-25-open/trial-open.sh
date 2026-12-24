#!/usr/bin/env bash
# Trial only, not for merging: how long two builds take to open one log
# of <writes> SETs of 32-byte values over 1,000,000 keys to a table that
# keeps its history, written as bench/restart.sh writes it, and the most
# each held. The log is written once, by the old build; each round opens
# it with both, the order swapped every round.
#
# Usage: bench/trial-open.sh <old binary> <new binary> [rounds] [writes]
# Needs valkey-cli, valkey-benchmark and GNU time (/usr/bin/time).
set -euo pipefail

old="$1"
new="$2"
rounds="${3:-5}"
writes="${4:-5000000}"
port=6390
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
dir="$(mktemp -d)"
server=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; rm -rf "$dir"' EXIT

export UMBRACHYX_DB="$dir/history.log"
"$old" branch bench --from main >/dev/null
"$old" serve bench --port "$port" 2>"$dir/serve.log" &
server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p "$port" -n "$writes" -r 1000000 -c 50 -P 64 -q \
  SET "key:__rand_int__" "$value" >/dev/null 2>&1
kill "$server"
wait "$server" 2>/dev/null || true
server=
# Cuts the zeros the server left, so every open below reads one file.
"$old" tables >/dev/null

open() {
  local round="$1" name="$2" bin="$3" seconds kib
  /usr/bin/time -f '%e %M' -o "$dir/time" "$bin" tables >/dev/null
  read -r seconds kib <"$dir/time"
  echo "\"$round\",\"$name\",\"$(wc -c <"$UMBRACHYX_DB" | tr -d ' ')\",\"$seconds\",\"$kib\""
}

echo '"round","binary","log_bytes","open_seconds","max_rss_kib"'
for round in $(seq 1 "$rounds"); do
  if [ $((round % 2)) -eq 1 ]; then
    open "$round" old "$old"
    open "$round" new "$new"
  else
    open "$round" new "$new"
    open "$round" old "$old"
  fi
done
