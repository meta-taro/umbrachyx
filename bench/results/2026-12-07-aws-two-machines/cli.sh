# Rows driven from this machine (8 vCPUs) to the servers on another (4 vCPUs) over the private network.
# Usage: bash cli.sh <server private address>
set -uo pipefail
A=$1; S=/mnt/nvme; cd $S
sudo apt-get update -qq && sudo apt-get install -y -qq build-essential git pkg-config >/dev/null
git clone -q --depth 1 --branch 9.1.3 https://github.com/valkey-io/valkey.git valkey && make -C valkey -j8 BUILD_TLS=no >/dev/null
export PATH="$S/valkey/src:$PATH"
for p in 6390 6391 6392 6393 6398 6399; do until valkey-cli -h $A -p $p ping >/dev/null 2>&1; do sleep 5; done; done
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
row() { local server="$1" label="$2"; shift 2
  echo "\"$server\",\"$label\",$(valkey-benchmark -h $A -p $port -r 1000000 --csv "$@" 2>/dev/null | grep -v '"test"' | cut -d, -f1,2,6,8)"; }
rows() { # the history servers keep every write, so they get smaller rows
  local n1=$1 n8=$2 n64=$3 nb=$4
  row "$name" "1 client" -n $n1 -c 1 SET $key $value
  row "$name" "8 clients" -n $n8 -c 8 SET $key $value
  row "$name" "64 clients" -n $n64 -c 64 SET $key $value
  row "$name" "64 clients, client of 4 threads" -n $n64 -c 64 --threads 4 SET $key $value
  row "$name" "256 clients, client of 4 threads" -n $n64 -c 256 --threads 4 SET $key $value
  row "$name" "50 clients, 64 at a time, client of 4 threads" -n $nb -c 50 -P 64 --threads 4 SET $key $value
  row "$name" "50 clients, 16 at a time, client of 4 threads" -n $nb -c 50 -P 16 --threads 4 GET $key; }
{
echo '"server","clients","test","rps","p50_latency_ms","p99_latency_ms"'
for round in 1 2 3; do
  for s in "umbrachyx, plain-async:6390:kv/bench/key:__rand_int__" "valkey, appendfsync everysec:6399:key:__rand_int__"; do
    name="${s%%:*}"; rest="${s#*:}"; port="${rest%%:*}"; key="${rest#*:}"
    valkey-benchmark -h $A -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q SET $key $value >/dev/null 2>&1
    rows 100000 500000 1000000 8000000
  done
  for s in "umbrachyx, history:$((6390 + round)):h/key:__rand_int__" "valkey, appendfsync always:6398:key:__rand_int__"; do
    name="${s%%:*}"; rest="${s#*:}"; port="${rest%%:*}"; key="${rest#*:}"
    valkey-benchmark -h $A -p $port -n 1000000 -r 1000000 -c 50 -P 64 -q SET $key $value >/dev/null 2>&1
    rows 50000 200000 500000 2000000
  done
done
} > ~/two-machines.csv
valkey-cli -h $A -p 6399 SET CLIENT-DONE 1
echo CLIENT-DONE
