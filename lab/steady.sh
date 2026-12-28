#!/usr/bin/env bash
# Seven machines spin for 20 s under Major Frame: does any processor idle while a machine waits? One line a second, with
# what the host itself says of its processors beside it.
set -euo pipefail
. "$(dirname "$0")/lib.sh"
base
A=$(machine a-1 a "$SPIN"); B=$(machine b-1 b "$SPIN"); vx machine wait "$A" running >/dev/null; vx machine wait "$B" running >/dev/null
fork_of "$B" b b-2 b-3 b-4 b-5 b-6 >/dev/null
date +%T.%N; mf_start; date +%T.%N
stat() { awk '/^cpu /{print $2+$3, $4, $5+$6, $7+$8, $9, $10}' /proc/stat; } # user, system, idle, interrupts, stolen, guest
was=$(stat); at=$(date +%s%N)
for _ in $(seq 20); do
  sleep 1; is=$(stat); t=$(date +%s%N)
  echo "$was $is $(( (t - at) / 1000000 ))" | awk '{printf "ms %d user %d sys %d idle %d irq %d stolen %d guest %d | ", $13, ($7-$1)*10, ($8-$2)*10, ($9-$3)*10, ($10-$4)*10, ($11-$5)*10, ($12-$6)*10}'
  was=$is; at=$t; "$MF" status --json | jq -c '[.partitions[] | {name, processors: (.processors * 100 | round / 100), wait_p99_us, turns}] + [.arrivals.longest_ms]'
done
ps -eLo policy,pcpu,comm --sort=-pcpu 2>/dev/null | head -20; mf_stop; cat mf.log
