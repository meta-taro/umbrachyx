#!/usr/bin/env bash
# Trial only, not for merging (#68): how long the serving threads and the
# thread that writes keep looking before they sleep, and how many serving
# threads there are, on a table with history, with Valkey's appendfsync
# always beside it. From 8 and 64 clients that wait for each reply.
#
# Usage: DELAY=50us bench/trial-spin.sh <out dir> <binary>
set -euo pipefail

out="$1"
bin="$2"
port=6390
keys=1000000
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
mkdir -p "$out"
server=
dir=
cleanup() {
  [ -n "${DELAY:-}" ] && sudo tc qdisc del dev lo root 2>/dev/null
  [ -n "$server" ] && kill "$server" 2>/dev/null
  [ -n "$dir" ] && rm -rf "$dir"
  return 0
}
trap cleanup EXIT

ticks() {
  for t in /proc/"$server"/task/*; do
    name="$(tr ' ' '_' < "$t/comm")"
    rest="$(sed 's/.*) //' "$t/stat")"
    set -- $rest
    echo "$name,$((${12} + ${13}))"
  done | awk -F, '{a[$1]+=$2} END {for (k in a) print k "," a[k]}' | sort
}

machine() {
  head -1 /proc/stat | awk '{s = 0; for (i = 2; i <= NF; i++) s += $i; print $5, s}'
}

ready() {
  until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
  valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q \
    SET kv/bench/key:__rand_int__ "$value" >/dev/null 2>&1
}

# start <variant>: an Umbrachyx server with the variant's settings.
start() {
  local variant="$1" threads=() stay= wspin= gather=
  case "$variant" in
    base) ;;
    stay0) stay=0 ;;
    stay200) stay=200 ;;
    t1) threads=(--threads 1) ;;
    t1stay0) threads=(--threads 1); stay=0 ;;
    wspin100) wspin=100 ;;
    wspin100stay0) wspin=100; stay=0 ;;
    gather20) gather=20 ;;
    gather100) gather=100 ;;
    *) echo "unknown variant $variant" >&2; exit 1 ;;
  esac
  dir="$(mktemp -d)"
  export UMBRACHYX_DB="$dir/log"
  "$bin" branch bench --from main >/dev/null
  env ${stay:+UMBRACHYX_TRIAL_STAY_AWAKE_US=$stay} ${wspin:+UMBRACHYX_TRIAL_WRITER_SPIN_US=$wspin} \
    ${gather:+UMBRACHYX_TRIAL_GATHER_US=$gather} \
    "$bin" serve bench --port "$port" "${threads[@]}" 2>"$dir/serve.log" &
  server=$!
  ready
}

start_valkey() {
  dir="$(mktemp -d)"
  valkey-server --port "$port" --dir "$dir" --appendonly yes --appendfsync always --save '' >/dev/null &
  server=$!
  ready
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
  local idle0 all0 idle1 all1 rate threads
  read -r idle0 all0 < <(machine)
  rate="$(valkey-benchmark -p "$port" -r "$keys" --csv "$@" 2>/dev/null | grep -v '"test"' | cut -d, -f2 | tr -d '"')"
  read -r idle1 all1 < <(machine)
  ticks > "$out/$name.after"
  threads="$(join -t, "$out/$name.before" "$out/$name.after" | awk -F, '$3 > $2 {printf "%s=%d ", $1, $3 - $2}')"
  echo "$name,$rate,busy=$((100 - 100 * (idle1 - idle0) / (all1 - all0)))%,$threads" | tee -a "$out/spin.csv"
}

tag="${DELAY:-0}"
if [ -n "${DELAY:-}" ]; then
  sudo tc qdisc add dev lo root netem delay "$DELAY"
fi

for round in 1 2 3; do
  for variant in valkey base t1 gather20 gather100; do
    if [ "$variant" = valkey ]; then start_valkey; else start "$variant"; fi
    row "$variant-d$tag-c8-r$round" -n 100000 -c 8 SET kv/bench/key:__rand_int__ "$value"
    row "$variant-d$tag-c64-r$round" -n 300000 -c 64 SET kv/bench/key:__rand_int__ "$value"
    row "$variant-d$tag-get64-r$round" -n 1000000 -c 64 GET kv/bench/key:__rand_int__
    stop
  done
done
