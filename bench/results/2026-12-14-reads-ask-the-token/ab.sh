#!/usr/bin/env bash
# ab.sh <rounds> <binary>...: a server of each binary in turn on a
# fresh log, a million keys written, then 2,000,000 GETs from 50 clients
# sending 16 at a time: from connections that sent no AUTH, and from
# connections that sent AUTH with a token for those keys.
# A line is: round, build, row, requests a second.
# The key and token are made in the temporary directory and removed with it.
# Synthetic keys and values only.
set -uo pipefail
rounds="$1"; shift
port=6394
value=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx
keys=1000000

row() {
  local label="$1"; shift
  local rate
  rate="$(valkey-benchmark -p "$port" -r "$keys" --csv "$@" 2>/dev/null | grep -v '"test"' | cut -d, -f2 | tr -d '"')"
  echo "$round,$name,$label,$rate"
}

for round in $(seq "$rounds"); do
  for binary in "$@"; do
    name="$(basename "$(dirname "$(dirname "$(dirname "$binary")")")")"
    dir="$(mktemp -d)"; export UMBRACHYX_DB="$dir/log"
    "$binary" branch bench --from main >/dev/null
    public_key="$("$binary" keygen "$dir/root.key")"
    "$binary" token issue --key "$dir/root.key" --subject agent:bench --branch bench \
      --prefix auth/ --columns v --operations read,write --purpose bench --expires-in 8h \
      >"$dir/token"
    "$binary" serve bench --port "$port" --public-key "$public_key" 2>/dev/null & server=$!
    until valkey-cli -p "$port" ping >/dev/null 2>&1; do sleep 0.1; done
    valkey-benchmark -p "$port" -n "$keys" -r "$keys" -c 50 -P 64 -q SET "auth/__rand_int__/v" "$value" >/dev/null 2>&1
    row get-open-c50-P16 -n 2000000 -c 50 -P 16 GET "auth/__rand_int__/v"
    row get-auth-c50-P16 -n 2000000 -c 50 -P 16 -a "$(cat "$dir/token")" GET "auth/__rand_int__/v"
    row get-open-c50-P16 -n 2000000 -c 50 -P 16 GET "auth/__rand_int__/v"
    row get-auth-c50-P16 -n 2000000 -c 50 -P 16 -a "$(cat "$dir/token")" GET "auth/__rand_int__/v"
    kill "$server"; wait "$server" 2>/dev/null || true
    rm -r "$dir"
  done
done
