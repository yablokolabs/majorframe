#!/usr/bin/env bash
# Tenant a has one machine; tenant b has one, and forks it five times, then ten more. What does a have, and how long do
# requests to a small service in a's machine take? Three ways, five times over: virtax as it comes, a cgroup of the same
# weight set by hand for each tenant, and Major Frame.
set -euo pipefail
. "$(dirname "$0")/lib.sh"
gcc -O2 -static "$(dirname "$0")/probe.c" -o probe
base; uname -r; nproc; lscpu | grep 'Model name'
A=$(machine a-1 a 'sleep 100000'); vx machine wait "$A" running >/dev/null; VA=$(new_vmms)
vx machine fs write "$A" /probe --input probe --mode 755
ROUNDS=$(vx machine exec "$A" -- /probe rounds)
B=$(machine b-1 b "$SPIN"); vx machine wait "$B" running >/dev/null; VB=$(new_vmms)

try() { # WAY FORKS: requests first, on a machine that is otherwise quiet; then a spins as well, for the shares
  local requests shares
  requests=$(vx machine exec "$A" -- /probe 5 "$ROUNDS")
  vx machine exec "$A" -- sh -c "timeout 5 sh -c '$SPIN'" >/dev/null 2>&1 & sleep 0.7
  shares=$(had 3.5 "$VA" "$VB"); wait $! || true
  echo "RESULT $(jq -nc --arg way "$1" --argjson forks "$2" --argjson r "$requests" --argjson s "$shares" '{way: $way, forks: $forks} + $r + {a_cpus: $s.cpus[0], b_cpus: $s.cpus[1], a_percent: $s.first_percent}')"
}
worker=/sys/fs/cgroup/system.slice/virtax-worker.service/cgroup.procs
all() {
  for _ in 1 2 3 4 5; do
    try stock "$1"
    by_hand "$VA" "$VB"; try cgroups "$1"
    for p in $VA $VB; do echo "$p" | sudo tee $worker >/dev/null; done
    mf_start; sleep 1; try majorframe "$1"; mf_stop
  done
}
fork_of "$B" b b-{2..6} >/dev/null; VB="$VB $(new_vmms)"; all 5
fork_of "$B" b b-{7..16} >/dev/null; VB="$VB $(new_vmms)"; all 15
free -m
