#!/usr/bin/env bash
# whole-tree.sh <bin>: under writes sent 64 at a time, how long the first
# page of UMBRA.CELLS and an UMBRA.DIFF from a commit 0.3 s before take,
# with the bytes each answered; then the same with no writes.
bin=$1; port=6395
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
$bin branch bench --from main >/dev/null
$bin serve bench --port $port 2>/dev/null & s=$!
until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
head() { valkey-cli -p $port UMBRA.LOG bench | grep -o '"commit":"[0-9a-f]*"' | sed -n 1p | cut -d'"' -f4; }
# Microseconds and bytes of one answer.
timed() { local a=$(date +%s%N); local n=$(valkey-cli -p $port "$@" | wc -c); echo "$(( ($(date +%s%N) - a) / 1000 ))us/${n}B"; }
round() {
  c=""; d=""
  for i in 1 2 3 4 5; do
    id=$(head); sleep 0.3
    c="$c $(timed UMBRA.CELLS bench)"
    d="$d $(timed UMBRA.DIFF $id bench)"
  done
  echo "$bin $1 cells: $c"
  echo "$bin $1 diff:  $d"
}
valkey-benchmark -p $port -n 4000000 -r 1000000 -c 50 -P 64 -t set -d 32 --csv 2>/dev/null | grep -v '"test"' > $dir/row &
load=$!
sleep 1.5
round writing
wait $load
echo "$bin rps,p50,p99,max ms: $(cut -d, -f2,5,7,8 $dir/row)"
round "at rest"
kill $s; wait $s 2>/dev/null; rm -rf $dir
