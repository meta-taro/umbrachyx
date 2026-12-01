#!/usr/bin/env bash
# open.sh <writer-bin> <bin>...: a log of three million SETs to a table that
# keeps its history, written once, then opened by each build three times:
# seconds from start to exit of a command that opens it, and the most
# memory it held.
port=6396
dir=$(mktemp -d); export UMBRACHYX_DB=$dir/log
$1 branch bench --from main >/dev/null
$1 serve bench --port $port 2>/dev/null & s=$!
until valkey-cli -p $port ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p $port -n 3000000 -r 1000000 -c 50 -P 64 -q -t set -d 32 >/dev/null 2>&1
kill $s; wait $s 2>/dev/null
echo "log bytes: $(stat -c %s $dir/log)"
shift
for r in 1 2 3; do for b in "$@"; do
  python3 -c 'import resource, subprocess, sys, time
a = time.time(); subprocess.run([sys.argv[1], "tables"], stdout=subprocess.DEVNULL, check=True)
print(f"{sys.argv[1]} opens in {time.time() - a:.2f} s, at most {resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss} KiB")' $b
done; done
rm -rf $dir
