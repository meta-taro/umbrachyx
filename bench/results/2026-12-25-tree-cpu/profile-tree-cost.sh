#!/usr/bin/env bash
# Profiles tree_cost <bin> for 6 s once its groups start going in; the
# program is stopped after, so it never ends while being recorded.
set -euo pipefail
bin="$1"
out="$2"
"$bin" 1000000 18000 500 >"$out.result" 2>"$out.err" &
pid=$!
until grep -q ready "$out.err"; do sleep 0.2; done
xcrun xctrace record --template 'Time Profiler' --attach "$pid" --time-limit 6s --output "$out.trace" >"$out.log" 2>&1 || true
kill "$pid" 2>/dev/null || true
xcrun xctrace export --input "$out.trace" --xpath '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]' >"$out.xml"
