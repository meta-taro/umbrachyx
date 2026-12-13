#!/bin/sh
# instructions.sh <commit_cost binary>...: the instructions and processor
# cycles one commit of one key costs in the process, with no disk and no
# thread, as macOS counts them for a process (`/usr/bin/time -l`). A count
# of instructions does not move with what else the machine is doing.
#
# A million keys are spread among 1.6 million, so that 3 commits in 8
# make a new key at first, or among themselves, so that every commit
# overwrites one. Commits are written 8 or 64 to a group; their cells
# enter the tree after each group (waiting=0) or once more than 512 wait.
# What filling the store costs (a run of no commits) is taken off.
# A build is named by the folder its binary is in.
commits=400000
count() { # binary commits group waiting among -> "instructions cycles"
  /usr/bin/time -l "$1" 1000000 "$2" sealed "$3" "$4" "$5" 2>&1 |
    awk '/instructions retired/{i=$1} /cycles elapsed/{y=$1} END{print i, y}'
}
for among in 1600000 1000000; do
  for binary in "$@"; do
    name="$(basename "$(dirname "$binary")")"
    filling="$(count "$binary" 0 8 0 "$among")"
    for group in 8 64; do
      for waiting in 0 512; do
        whole="$(count "$binary" "$commits" "$group" "$waiting" "$among")"
        echo "$filling $whole" | awk -v b="$name" -v g="$group" -v w="$waiting" -v a="$among" -v c="$commits" \
          '{printf "%s among=%d group=%d waiting=%d instructions_per_commit=%d cycles_per_commit=%d\n", b, a, g, w, ($3-$1)/c, ($4-$2)/c}'
      done
    done
  done
done
