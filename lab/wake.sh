#!/usr/bin/env bash
# Where a small service's time goes when its machine wakes among many that spin: running, or waiting for a processor?
set -euo pipefail
. "$(dirname "$0")/lib.sh"
gcc -O2 -static "$(dirname "$0")/probe.c" -o probe
base; lscpu | grep 'Model name'
A=$(machine a-1 a 'sleep 100000'); vx machine wait "$A" running >/dev/null; VA=$(new_vmms)
vx machine fs write "$A" /probe --input probe --mode 755
ROUNDS=$(vx machine exec "$A" -- /probe rounds)
B=$(machine b-1 b "$SPIN"); vx machine wait "$B" running >/dev/null; VB=$(new_vmms)
fork_of "$B" b b-{2..6} >/dev/null; VB="$VB $(new_vmms)"
count() { sudo bash -c "cat /proc/$VA/task/*/schedstat" | awk '{r += $1; w += $2; n += $3} END {print r, w, n}'; }
kvm() { sudo bash -c "cd /sys/kernel/debug/kvm/$VA-*/ && grep -s . * | grep -E ':[0-9]+\$' | sort; for t in /proc/$VA/task/*; do echo sched_\$(cat \$t/comm)_\$(grep -s nr_migrations \$t/sched | tr -d ' '); done | sort" ; }
try() {
  local was is requests
  kvm > kvm.was; was=$(count); requests=$(vx machine exec "$A" -- /probe 5 "$ROUNDS"); is=$(count); kvm > kvm.is
  join -t: kvm.was kvm.is | awk -F: '$3 - $2 > 100 {printf "%s %.1f  ", $1, ($3 - $2) / 500} END {print ""}'
  echo "RESULT $1 $requests $(echo "$was $is" | awk '{printf "per request: ran %.0f us, waited %.0f us, %.1f turns", ($4-$1)/5e5, ($5-$2)/5e5, ($6-$3)/500}')"
}
worker=/sys/fs/cgroup/system.slice/virtax-worker.service/cgroup.procs
for _ in 1 2; do
  by_hand "$VA" "$VB"; try cgroups
  for p in $VA $VB; do echo "$p" | sudo tee $worker >/dev/null; done
  mf_start; sleep 1; try majorframe; mf_stop
done
echo 0 | sudo tee /sys/module/kvm/parameters/halt_poll_ns; mf_start; sleep 1; try "majorframe, no halt polling"; mf_stop
