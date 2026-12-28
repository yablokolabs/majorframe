#!/usr/bin/env bash
# One machine is guaranteed 5 ms of a processor in every 20, among twelve tenants that each spin: its even part would be
# 3 ms. Is the guarantee kept, by the scheduler's own count and by the machine's own clock? Then the agent is killed: do
# machines run on?
set -euo pipefail
. "$(dirname "$0")/lib.sh"
gcc -O2 -static "$(dirname "$0")/probe.c" -o probe
base; lscpu | grep 'Model name'; grep CONFIG_HZ= "/boot/config-$(uname -r)"
S=$(machine sure sure 'sleep 100000' --label majorframe.guarantee=5ms/20ms); vx machine wait "$S" running >/dev/null
vx machine fs write "$S" /probe --input probe --mode 755
for n in {1..12}; do M=$(machine "t-$n" "t-$n" "$SPIN"); done; vx machine wait "$M" running >/dev/null; sleep 5
gaps() { echo "RESULT $1 $(vx machine exec "$S" -- /probe gaps 15)"; }
gaps stock
echo 'guarantee_label = "nobody.asks"' > even.toml; mf_start --config even.toml; sleep 1; gaps "even shares"; mf_stop
mf_start; sleep 1; gaps "guarantee"; "$MF" status
"$MF" status --json | jq -c '"RESULT frames", (.partitions[] | select(.guarantee) | {frames, frames_short})'
L=$(machine late a 'sleep 100000' --label majorframe.guarantee=19ms/20ms); vx machine wait "$L" running >/dev/null; sleep 2
echo "== one that does not fit"; "$MF" status | tail -5

cat mf.log; echo "== kill -9 while machines run"
VMMS=$(new_vmms); echo "RESULT before: $(had 2 "$VMMS" | jq -c .cpus)"; sudo pkill -KILL -x majorframe
echo "RESULT killed: $(had 2 "$VMMS" | jq -c .cpus), sched_ext $(sudo cat /sys/kernel/sched_ext/state)"
vx machine exec "$S" -- echo "the machine still answers"
mf_start; sleep 2; "$MF" status; mf_stop
