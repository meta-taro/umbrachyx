#!/usr/bin/env bash
# The row of 50 clients sending 64 SETs at a time, on a fresh log filled
# with a million keys; the server is profiled with Time Profiler for 5 s
# in the middle of the measured run. macOS only.
#
# Usage: profile-p64.sh <server binary> <output prefix>
set -euo pipefail
B="$1"
out="$2"
dir="$(mktemp -d)"
export UMBRACHYX_DB="$dir/log"
"$B" branch bench --from main >/dev/null
"$B" serve bench --port 6393 2>/dev/null &
server=$!
trap 'kill $server 2>/dev/null || true; rm -rf "$dir"' EXIT
until valkey-cli -p 6393 ping >/dev/null 2>&1; do sleep 0.2; done
valkey-benchmark -p 6393 -t set -n 1000000 -r 1000000 -d 32 -c 50 -P 64 -q >/dev/null 2>&1
valkey-benchmark -p 6393 -t set -n 4000000 -r 1000000 -d 32 -c 50 -P 64 --csv >"$out.csv" 2>/dev/null &
bench=$!
sleep 3
xcrun xctrace record --template 'Time Profiler' --attach "$server" --time-limit 5s --output "$out.trace" >"$out.log" 2>&1 || true
wait "$bench" || true
cat "$out.csv"
xcrun xctrace export --input "$out.trace" --xpath '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]' >"$out.xml"
