#!/usr/bin/env bash
# get.sh <bin>: GETs sent 16 at a time after a fill and writes, and again
# after a restart on the same log.
bin=$1; port=6392
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
get() { valkey-benchmark -p $port -n 2000000 -r 1000000 -c 50 -P 16 -t get --csv 2>/dev/null | grep -v '"test"' | cut -d, -f2; }
serve() { $bin serve bench --port $port 2>/dev/null & s=$!; until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done; }
$bin branch bench --from main >/dev/null
serve
valkey-benchmark -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
valkey-benchmark -p $port -n 2000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
for c in 8 64 256; do valkey-benchmark -p $port -n 200000 -r 1000000 -c $c -q -t set -d 32 >/dev/null 2>&1; done
valkey-benchmark -p $port -n 100000 -r 1000000 -c 1 -q -t set,get -d 32 >/dev/null 2>&1
echo "$bin served the writes: $(get) $(get)"
kill $s; wait $s 2>/dev/null
serve
echo "$bin restarted: $(get) $(get)"
kill $s; wait $s 2>/dev/null; rm -rf $dir
