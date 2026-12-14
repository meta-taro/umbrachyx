#!/usr/bin/env bash
# ab.sh <rounds> <binary>...: a server of each binary in turn on a fresh
# log, a million keys written to a table with history, then four rows of
# valkey-benchmark, with each thread's processor time over each row in
# clock ticks (100 a second):
#
#   set-c8, set-c64   200,000 SETs from 8 and from 64 clients that wait
#                     for each reply
#   get-c50-P16       2,000,000 GETs from 50 clients sending 16 at a time
#   set-c50-P16       1,000,000 SETs sent the same way
#
# A line is: round, build, row, requests a second, ticks by thread.
# A build is named by the folder two above its binary. TMPDIR chooses the
# disk the log is on. Synthetic keys and values only.
set -uo pipefail
rounds="$1"; shift
port=6394
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
keys=1000000

# Thread names hold spaces, so a thread's fields are counted from the
# bracket that closes its name: user and system time are the 12th and
# 13th after it.
ticks() {
  for task in /proc/"$1"/task/*; do
    echo "$(tr ' ' _ < "$task/comm") $(sed 's/.*) //' "$task/stat" | awk '{print $12+$13}')"
  done | awk '{sum[$1]+=$2} END{for (name in sum) printf "%s=%d ", name, sum[name]}'
}

spent() {
  awk -v before="$1" -v after="$2" 'BEGIN{
    n=split(before,b," "); for(i=1;i<=n;i++){split(b[i],kv,"="); was[kv[1]]=kv[2]}
    n=split(after,a," "); total=0
    for(i=1;i<=n;i++){split(a[i],kv,"="); d=kv[2]-was[kv[1]]; total+=d; if(d>0) printf "%s=%d ", kv[1], d}
    printf "total=%d", total}'
}

row() {
  local label="$1"; shift
  local before after rate
  before="$(ticks "$server")"
  rate="$(valkey-benchmark -p "$port" -r "$keys" --csv "$@" 2>/dev/null | grep -v '"test"' | cut -d, -f2 | tr -d '"')"
  after="$(ticks "$server")"
  echo "$round,$name,$label,$rate,$(spent "$before" "$after")"
}

for round in $(seq "$rounds"); do
  for binary in "$@"; do
    name="$(basename "$(dirname "$(dirname "$binary")")")"
    dir="$(mktemp -d)"; export UMBRACHYX_DB="$dir/log"
    "$binary" branch bench --from main >/dev/null
    "$binary" serve bench --port "$port" 2>/dev/null & server=$!
    until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
    valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "key:__rand_int__" "$value" >/dev/null 2>&1
    row set-c8 -n 200000 -c 8 SET "key:__rand_int__" "$value"
    row set-c64 -n 200000 -c 64 SET "key:__rand_int__" "$value"
    row get-c50-P16 -n 2000000 -c 50 -P 16 GET "key:__rand_int__"
    row set-c50-P16 -n 1000000 -c 50 -P 16 SET "key:__rand_int__" "$value"
    kill "$server"; wait "$server" 2>/dev/null || true
    rm -r "$dir"
  done
done
