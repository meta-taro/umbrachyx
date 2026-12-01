#!/usr/bin/env bash
# load.sh <bin>: under writes sent 64 at a time, the slowest write, and how
# long a question about history and a listing of keys take meanwhile.
bin=$1; port=6395
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
$bin branch bench --from main >/dev/null
$bin serve bench --port $port 2>/dev/null & s=$!
until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
valkey-benchmark -p $port -n 4000000 -r 1000000 -c 50 -P 64 -t set -d 32 --csv 2>/dev/null | grep -v '"test"' > $dir/row &
load=$!
sleep 1.5
ms() { local a=$(date +%s%N); "$@" >/dev/null 2>&1; echo $(( ($(date +%s%N) - a) / 1000 )); }
h=""; k=""
for i in 1 2 3 4 5; do
  h="$h $(ms valkey-cli -p $port UMBRA.HISTORY bench key:00000000000$i)"
  k="$k $(ms valkey-cli -p $port SCAN 0 COUNT 10)"
  sleep 0.3
done
wait $load
echo "$bin rps,p50,p99,max ms: $(cut -d, -f2,5,7,8 $dir/row)"
echo "$bin history, microseconds: $h"
echo "$bin scan, microseconds:    $k"
kill $s; wait $s 2>/dev/null; rm -rf $dir
