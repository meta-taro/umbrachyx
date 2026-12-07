#!/usr/bin/env bash
# pending-stages.sh <bin>: UMBRA.PENDING and UMBRA.BRANCHES after a branch
# has taken a hundred thousand, a million and five million commits.
bin=$1; port=6397
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
$bin branch bench --from main >/dev/null
$bin serve bench --port $port 2>/dev/null & s=$!
until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done
timed() { local a=$(date +%s%N); local n=$(valkey-cli -p $port "$@" | wc -c); echo "$(( ($(date +%s%N) - a) / 1000 ))us/${n}B"; }
total=0
for n in 100000 900000 4000000; do
  valkey-benchmark -p $port -n $n -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
  total=$((total + n))
  echo "$bin commits=$total pending: $(timed UMBRA.PENDING) $(timed UMBRA.PENDING) branches: $(timed UMBRA.BRANCHES)"
done
kill $s; wait $s 2>/dev/null; rm -rf $dir
