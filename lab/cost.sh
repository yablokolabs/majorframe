#!/usr/bin/env bash
# What does the scheduler itself cost? Two machines of one processor each, one to a processor, work without a break: how
# much do both get done, under the kernel's own scheduler and under Major Frame? Then with four more machines beside them.
set -euo pipefail
. "$(dirname "$0")/lib.sh"
gcc -O2 -static "$(dirname "$0")/probe.c" -o probe
base; lscpu | grep 'Model name'
for n in 1 2 3 4 5 6; do
  M[$n]=$(machine "m-$n" "t-$n" 'sleep 100000'); vx machine wait "${M[$n]}" running >/dev/null
  vx machine fs write "${M[$n]}" /probe --input probe --mode 755
done
VMMS=$(new_vmms)
try() { # WAY MACHINES
  local n was=$(sudo python3 -c "$RAN" $VMMS)
  for n in $(seq "$2"); do vx machine exec "${M[$n]}" -- /probe work 6 > "work.$n" & done; wait $(jobs -p | tail -n "$2")
  echo "RESULT $(cat $(seq -f work.%g "$2") | jq -sc --arg way "$1" --argjson n "$2" --argjson ran $(($(sudo python3 -c "$RAN" $VMMS) - was)) \
    '{way: $way, machines: $n, rounds_per_s: ([.[].rounds_per_s] | add), rounds_per_cpu_s: (([.[].rounds_per_s] | add) * 6 / ($ran / 1e9) | round)}')"
}
RAN='import sys,glob
print(sum(int(open(f).read().split()[0]) for p in sys.argv[1:] for f in glob.glob(f"/proc/{p}/task/*/schedstat")))'
for _ in 1 2 3; do
  for n in 2 6; do try stock $n; done
  mf_start; sleep 1; for n in 2 6; do try majorframe $n; done; mf_stop
done
