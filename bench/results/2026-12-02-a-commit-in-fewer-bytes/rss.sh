#!/usr/bin/env bash
# rss.sh <bin>: resident KiB after the SETs of gets-after-writes.sh.
bin=$1; port=6392
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
$bin branch bench --from main >/dev/null
$bin serve bench --port $port 2>/dev/null & s=$!
until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
valkey-benchmark -p $port -n 2000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
for c in 8 64 256; do valkey-benchmark -p $port -n 200000 -r 1000000 -c $c -q -t set -d 32 >/dev/null 2>&1; done
sleep 2
echo "$bin rss_kib $(awk '/VmRSS/{print $2}' /proc/$s/status)"
kill $s; wait $s 2>/dev/null; rm -rf $dir
