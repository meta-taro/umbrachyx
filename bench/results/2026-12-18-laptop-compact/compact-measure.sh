#!/usr/bin/env bash
# Plain table: 5M SETs over 1M keys, then open time, compact, sizes, open time.
set -euo pipefail
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
writes="${1:-5000000}"; port=6391; keys=1000000; value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
dir="$(mktemp -d)"; server=
trap '[ -n "$server" ] && kill "$server" 2>/dev/null; rm -rf "$dir"' EXIT
cargo build --quiet --release -p umbrachyx
bin=target/release/umbrachyx
now() { perl -MTime::HiRes=time -e 'printf "%.3f\n", time'; }
export UMBRACHYX_DB="$dir/plain.log"
"$bin" table kv plain --who bench --why measure >/dev/null
"$bin" branch bench --from main >/dev/null
"$bin" serve bench --port "$port" 2>"$dir/serve.log" & server=$!
until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
valkey-benchmark -p "$port" -n "$writes" -r "$keys" -c 50 -P 64 -q SET "kv/bench/key:__rand_int__" "$value" >/dev/null 2>&1
kill "$server"; wait "$server" 2>/dev/null || true; server=
# the server leaves a reserve of zeros; a CLI open gives them back
"$bin" tables >/dev/null
for run in 1 2 3; do b=$(now); "$bin" tables >/dev/null; e=$(now); echo "before open $run: $(perl -e "printf '%.2f', $e - $b") s"; done
echo "before log bytes: $(wc -c <"$UMBRACHYX_DB" | tr -d ' ')"
b=$(now); "$bin" compact; e=$(now); echo "compact took: $(perl -e "printf '%.2f', $e - $b") s"
for file in "$dir"/plain.log "$dir"/plain.log.base-*; do echo "$(basename "$file"): $(wc -c <"$file" | tr -d ' ') bytes"; done
for run in 1 2 3; do b=$(now); "$bin" tables >/dev/null; e=$(now); echo "after open $run: $(perl -e "printf '%.2f', $e - $b") s"; done
echo "after log+base bytes: $(cat "$dir"/plain.log "$dir"/plain.log.base-* | wc -c | tr -d ' ')"
echo "a key reads: $("$bin" get main kv/bench/key:000000000001 || true)"
