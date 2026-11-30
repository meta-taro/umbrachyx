#!/usr/bin/env bash
# Trial only, not for merging: the first writes after a plain-async
# table was filled by 50 clients sending 64 at a time. Do they wait
# because the fill left the puts held ahead of the disk at their bound
# and a sync under way? Each round fills a fresh server, then writes
# from 8 clients, at once or after a pause, and says what the server
# counted during those writes alone.
#
# Usage: bench/trial.sh <umbrachyx binary> [rounds]
set -uo pipefail
bin="$1"
rounds="${2:-3}"
port=6390
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
key=kv/bench/key:__rand_int__

counts() { # start-in-microseconds: what the server counted from then on
  awk -v start="$1" '
    /^stats / {
      for (i = 2; i <= NF; i++) { split($i, kv, "="); now[kv[1]] = kv[2] }
      if (now["t"] < start) { for (k in now) was[k] = now[k]; next }
      if (!ended && now["syncs"] > was["syncs"]) {
        ended = 1; first_us = now["last_sync_us"]; first_end = now["t"] - start
      }
    }
    END {
      printf "%d,%d,%d,%d,%d,%d,%d,%s,%s", was["syncing"], was["aside_full"],
        now["aside_full"] - was["aside_full"], now["no_room"] - was["no_room"],
        now["queued_taken"] - was["queued_taken"],
        now["looked_for_aside_in_vain"] - was["looked_for_aside_in_vain"],
        now["syncs"] - was["syncs"], first_us, first_end
    }' "$dir/err"
}

one() { # name bound-in-MiB pause-in-seconds
  local name="$1" start
  dir="$(mktemp -d)"
  export UMBRACHYX_DB="$dir/log" UMBRACHYX_TRIAL_STATS=1 UMBRACHYX_TRIAL_MAX_UNSYNCED_MIB="$2"
  "$bin" table kv plain-async --who bench --why trial >/dev/null
  "$bin" branch bench --from main >/dev/null
  "$bin" serve bench --port "$port" 2>"$dir/err" &
  local server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -n 1000000 -r 1000000 -c 50 -P 64 -q SET "$key" "$value" >/dev/null 2>&1
  sleep "$3"
  start="$(date +%s%6N)"
  valkey-benchmark -p "$port" -r 1000000 -n 300000 --csv -c 8 SET "$key" "$value" 2>/dev/null |
    grep -v '"test"' | cut -d, -f2,5,7,8 | tr -d '"' >"$dir/rps"
  sleep 0.2
  echo "$name,$2,$3,$(cat "$dir/rps"),$(counts "$start")"
  kill "$server"
  wait "$server" 2>/dev/null
  rm -r "$dir"
}

nproc
lscpu | grep -E '^(Model name|Thread|Core)'
echo 'name,bound_mib,pause_s,rps,p50_ms,p99_ms,max_ms,syncing_at_start,full_before,full,no_room,queued_taken,looked_in_vain,syncs,first_sync_us,first_sync_ended_us_after_start'
for _ in $(seq "$rounds"); do
  for stall in 0 150 400; do
    export UMBRACHYX_TRIAL_SYNC_STALL_MS="$stall"
    one "stall-$stall" 4 0
    one "stall-$stall" 48 0
  done
done
