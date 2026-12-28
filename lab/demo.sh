#!/usr/bin/env bash
# Records the terminal session of the video: demo.out holds what the terminal showed and demo.tim when. Nothing in it is
# made up; only the typing is played by a script.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); . "$here/lib.sh"
if [ "${1:-}" != session ]; then
  base
  A=$(machine a-1 a "$SPIN"); B=$(machine b-1 b "$SPIN")
  vx machine wait "$A" running >/dev/null; vx machine wait "$B" running >/dev/null; sleep 2
  export B BOOT
  script -q -e -c "stty cols 108 rows 28; bash $here/demo.sh session" --log-out demo.out --log-timing demo.tim
  for f in demo.out demo.tim; do echo "BEGIN $f"; gzip -9 < $f | base64; echo "END $f"; done # to be taken from the job's log
  exit
fi

majorframe() { sudo env VIRTAX_API="$VIRTAX_API" VIRTAX_API_KEY="$VIRTAX_API_KEY" "$MF" "$@"; }
note() { printf '\e[2J\e[H\e[36m# %s\e[0m\n' "$1"; sleep 1.5; }
run() { # SHOWN [COMMAND]
  printf '\e[32m$\e[0m '; local i; for ((i = 0; i < ${#1}; i++)); do printf '%s' "${1:i:1}"; sleep 0.025; done; echo; sleep 0.3
  eval "${2:-$1}"; echo; sleep 1.5
}
export TERM=xterm-256color
note "Two tenants, one busy machine each, on two processors. This is virtax as it comes."
run "majorframe look"
note "Tenant b forks its machine five times."
run "for n in 2 3 4 5 6; do vx machine create ... --point b-1 --name b-\$n --label tenant=b; done" 'fork_of "$B" b b-{2..6} 2>/dev/null'
run "majorframe look"; sleep 2
note "Now with Major Frame. Meanwhile, tenant b forks ten more."
majorframe run >mf.log 2>&1 &
sleep 1; (sleep 4; fork_of "$B" b b-{7..16} >/dev/null 2>&1) &
run "majorframe top" 'timeout --foreground 22 "$MF" top || true'
note "Tenant a adds a database, guaranteed 5 ms of a processor in every 20. It is still tenant a's."
run "vx machine create ... --name db --label tenant=a --label majorframe.guarantee=5ms/20ms" \
  'machine db a "$SPIN" --label majorframe.guarantee=5ms/20ms 2>/dev/null'
run "majorframe top" 'timeout --foreground 9 "$MF" top || true'
note "And if the agent dies?"
run "kill -9 \$(pidof majorframe); cat /sys/kernel/sched_ext/state" 'sudo pkill -KILL -x majorframe; sleep 0.5; sudo cat /sys/kernel/sched_ext/state'
run "majorframe look"; sleep 2
