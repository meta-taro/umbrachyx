#!/usr/bin/env bash
# pending-writing.sh <bin>: a branch of a million commits, then
# UMBRA.PENDING three times while 50 clients send two million SETs 64 at a
# time; with the SETs' rate and latencies.
bin=$1; port=6397
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
$bin branch bench --from main >/dev/null
$bin serve bench --port $port 2>/dev/null & s=$!
until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done
timed() { local a=$(date +%s%N); local n=$(valkey-cli -p $port "$@" | wc -c); echo "$(( ($(date +%s%N) - a) / 1000 ))us/${n}B"; }
valkey-benchmark -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
valkey-benchmark -p $port -n 2000000 -r 1000000 -c 50 -P 64 -t set -d 32 --csv 2>/dev/null | grep -v '"test"' > $dir/row &
load=$!
sleep 1.5
p=""; for i in 1 2 3; do p="$p $(timed UMBRA.PENDING)"; sleep 0.3; done
wait $load
echo "$bin writing pending: $p"
echo "$bin rps,p50,p99,max ms: $(cut -d, -f2,5,7,8 $dir/row)"
kill $s; wait $s 2>/dev/null; rm -rf $dir
