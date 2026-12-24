#!/usr/bin/env bash
# tree_cost, two builds in turn: <old> <new> [rounds] [group] [groups]
set -euo pipefail
a="$1"
b="$2"
rounds="${3:-5}"
group="${4:-18000}"
groups="${5:-110}"
echo "round,side,wall_ns_per_cell,cpu_ns_per_cell"
for r in $(seq "$rounds"); do
  if [ $((r % 2)) -eq 1 ]; then order="A B"; else order="B A"; fi
  for side in $order; do
    bin="$a"
    [ "$side" = B ] && bin="$b"
    line=$("$bin" 1000000 "$group" "$groups" 2>/dev/null)
    wall=$(echo "$line" | sed 's/.* ns_per_cell=\([0-9]*\).*/\1/')
    cpu=$(echo "$line" | sed 's/.*cpu_ns_per_cell=//')
    echo "$r,$side,$wall,$cpu"
  done
done
