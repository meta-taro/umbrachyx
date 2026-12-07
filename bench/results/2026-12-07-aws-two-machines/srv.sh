# Servers for rows driven from another machine, then perf stat of one client's writes.
# Usage: bash srv.sh <own private address>
set -uo pipefail
A=$1; S=/mnt/nvme; cd $S
sudo apt-get update -qq && sudo apt-get install -y -qq build-essential git pkg-config curl "linux-tools-$(uname -r)" linux-tools-common >/dev/null || echo "perf not installed"
[ -x ~/.cargo/bin/rustup ] || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
. ~/.cargo/env
git clone -q --depth 1 --branch 9.1.3 https://github.com/valkey-io/valkey.git valkey && make -C valkey -j4 BUILD_TLS=no >/dev/null
git clone -q https://github.com/meta-taro/umbrachyx.git repo
for c in b42f862 0750e61; do git -C repo worktree add -q ../$c $c; (cd $c && cargo build -q --release -p umbrachyx); cp $c/target/release/umbrachyx b-$c; done
export PATH="$S/valkey/src:$PATH"
ulimit -n 65536
bin=$S/b-b42f862
d=$S/net/plain; mkdir -p $d; UMBRACHYX_DB=$d/log $bin table kv plain-async --who bench --why net >/dev/null
UMBRACHYX_DB=$d/log $bin branch bench --from main >/dev/null
UMBRACHYX_DB=$d/log nohup $bin serve bench --bind $A --port 6390 >$d/out 2>&1 &
for r in 1 2 3; do d=$S/net/h$r; mkdir -p $d; UMBRACHYX_DB=$d/log $bin branch bench --from main >/dev/null
  UMBRACHYX_DB=$d/log nohup $bin serve bench --bind $A --port $((6390 + r)) >$d/out 2>&1 & done
for p in 6398:always 6399:everysec; do mkdir -p $S/net/v${p%%:*}
  nohup valkey-server --bind $A --protected-mode no --port ${p%%:*} --dir $S/net/v${p%%:*} --save '' --appendonly yes --appendfsync ${p#*:} >$S/net/v${p%%:*}/out 2>&1 & done
sleep 2; ss -ltn | grep -c ':639[0-9]'; echo SERVERS-UP
until [ "$(valkey-cli -h $A -p 6399 GET CLIENT-DONE)" = 1 ]; do sleep 10; done
pkill umbrachyx; pkill valkey-server; sleep 2
out=~/perf; mkdir -p $out; ev=task-clock,context-switches,cpu-migrations,cycles,instructions,cache-references,cache-misses,LLC-load-misses
for round in 1 2 3; do for c in 0750e61 b42f862; do
  dir=$(mktemp -d -p $S); export UMBRACHYX_DB=$dir/log; b=$S/b-$c
  $b branch bench --from main >/dev/null; $b serve bench --port 6380 2>/dev/null & s=$!
  until valkey-cli -p 6380 ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p 6380 -t set -n 3000000 -r 1000000 -d 32 -c 50 -P 64 -q >/dev/null 2>&1
  valkey-benchmark -p 6380 -t set -n 200000 -r 1000000 -d 32 -c 64 -q >/dev/null 2>&1
  valkey-benchmark -p 6380 -t set -n 200000 -r 1000000 -d 32 -c 256 -q >/dev/null 2>&1
  sudo perf stat -e $ev -p $s -o $out/$round-$c.txt -- sleep 1000 & p=$!
  sleep 0.5; valkey-benchmark -p 6380 -t set -n 100000 -r 1000000 -d 32 -c 1 --csv > $out/$round-$c.csv 2>/dev/null
  sudo pkill -INT -f "perf stat -e"; wait $p 2>/dev/null
  kill $s; wait $s 2>/dev/null; rm -rf "$dir"
done; done
echo PERF-DONE
