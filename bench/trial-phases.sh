#!/usr/bin/env bash
# Trial only, not for merging (#68): where a group of commits spends its
# time, on a table with history and on a plain one, from 8 and 64 clients.
# The build prints a `phase` line every 5000 groups (the mean over them);
# each row keeps the lines printed while it ran.
#
# Usage: bench/trial-phases.sh <out dir> <binary>
set -euo pipefail

out="$1"
bin="$2"
port=6390
keys=1000000
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
mkdir -p "$out"
server=
dir=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; [ -n "$dir" ] && rm -rf "$dir"' EXIT

# Processor time (ticks) of each thread, by name.
ticks() {
  for t in /proc/"$server"/task/*; do
    name="$(tr ' ' '_' < "$t/comm")"
    rest="$(sed 's/.*) //' "$t/stat")"
    set -- $rest
    echo "$name,$((${12} + ${13}))"
  done | awk -F, '{a[$1]+=$2} END {for (k in a) print k "," a[k]}' | sort
}

# Idle and total ticks of the whole machine.
machine() {
  head -1 /proc/stat | awk '{s = 0; for (i = 2; i <= NF; i++) s += $i; print $5, s}'
}

start() {
  local engine="$1"
  dir="$(mktemp -d)"
  export UMBRACHYX_DB="$dir/log"
  if [ "$engine" != history ]; then
    "$bin" table kv "$engine" --who bench --why trial >/dev/null
  fi
  "$bin" branch bench --from main >/dev/null
  "$bin" serve bench --port "$port" 2>"$dir/serve.log" &
  server=$!
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q \
    SET kv/bench/key:__rand_int__ "$value" >/dev/null 2>&1
}

stop() {
  kill "$server"
  wait "$server" 2>/dev/null || true
  server=
  rm -rf "$dir"
  dir=
}

row() {
  local name="$1"
  shift
  ticks > "$out/$name.before"
  local from idle0 all0 idle1 all1 rate threads
  from="$(wc -c < "$dir/serve.log")"
  read -r idle0 all0 < <(machine)
  rate="$(valkey-benchmark -p "$port" -r "$keys" --csv "$@" 2>/dev/null | grep -v '"test"' | cut -d, -f2 | tr -d '"')"
  read -r idle1 all1 < <(machine)
  ticks > "$out/$name.after"
  threads="$(join -t, "$out/$name.before" "$out/$name.after" | awk -F, '$3 > $2 {printf "%s=%d ", $1, $3 - $2}')"
  echo "$name,$rate,busy=$((100 - 100 * (idle1 - idle0) / (all1 - all0)))%,$threads" | tee -a "$out/summary.csv"
  tail -c +"$((from + 1))" "$dir/serve.log" | grep '^phase' | sed "s/^/$name,/" | tee -a "$out/phases.csv" || true
}

# With DELAY set (as `50us`), every packet on the loopback waits that
# long, as a client on another machine's would.
delay="${DELAY:-}"
if [ -n "$delay" ]; then
  sudo tc qdisc add dev lo root netem delay "$delay"
  trap 'sudo tc qdisc del dev lo root 2>/dev/null; [ -n "$server" ] && kill "$server" 2>/dev/null; [ -n "$dir" ] && rm -rf "$dir"' EXIT
fi
tag="${delay:-0}"

for round in 1 2 3; do
  for engine in history plain valkey; do
    if [ "$engine" = valkey ]; then
      dir="$(mktemp -d)"
      valkey-server --port "$port" --dir "$dir" --appendonly yes --appendfsync always --save '' >/dev/null &
      server=$!
      until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
      valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET kv/bench/key:__rand_int__ "$value" >/dev/null 2>&1
      : > "$dir/serve.log"
    else
      start "$engine"
    fi
    row "$engine-d$tag-c8-r$round" -n 100000 -c 8 SET kv/bench/key:__rand_int__ "$value"
    row "$engine-d$tag-c64-r$round" -n 300000 -c 64 SET kv/bench/key:__rand_int__ "$value"
    stop
  done
done
