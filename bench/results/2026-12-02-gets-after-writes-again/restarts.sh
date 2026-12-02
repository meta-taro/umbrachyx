#!/usr/bin/env bash
# restarts.sh <bin>: the writes of gets-after-writes.sh once, then five
# restarts on the same log, each with three runs of GETs sent 16 at a time.
bin=$1; port=6392
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
get() { valkey-benchmark -p $port -n 2000000 -r 1000000 -c 50 -P 16 -t get --csv 2>/dev/null | grep -v '"test"' | cut -d, -f2; }
serve() { $bin serve bench --port $port 2>/dev/null & s=$!; until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done; }
$bin branch bench --from main >/dev/null
serve
valkey-benchmark -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
valkey-benchmark -p $port -n 2000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
kill $s; wait $s 2>/dev/null
for r in 1 2 3 4 5; do
  t0=$(date +%s.%N); serve; t1=$(date +%s.%N)
  echo "$bin restart $r open_s $(echo "$t1 - $t0" | bc) gets: $(get) $(get) $(get)"
  kill $s; wait $s 2>/dev/null
done
rm -rf $dir
