# Shared by the lab scripts: machines on the one-node cluster that lab/up.sh makes.
vxj() { vx "$@" --json; }

# base: one small disk that every machine boots a copy of
base() { BOOT=$(vxj disk from-image docker.io/library/busybox:1.37 --name base | jq -r .id); vx disk wait "$BOOT" >/dev/null; }

# machine NAME TENANT SCRIPT [FLAG...]: starts a machine that runs SCRIPT, and prints its id
machine() {
  local name=$1 tenant=$2 script=$3 disk; shift 3
  disk=$(vxj disk copy "$BOOT" --name "$name-boot" | jq -r .id)
  vx machine create "$disk" --name "$name" --memory 256M --label "tenant=$tenant" "$@" --json -- sh -c "$script" | jq -r .id
}

# fork_of ID TENANT NAME...: captures the machine once and starts a fork of it under each name
fork_of() {
  local of=$1 tenant=$2 point disk name id; shift 2
  point=$(vxj machine capture "$of" --name "$1-point" | jq -r .id); vx point wait "$point" >/dev/null
  disk=$(vxj point get "$point" | jq -r '.disks[0].disk')
  for name; do
    id=$(vxj machine create "$(vxj disk copy "$disk" --name "$name-boot" | jq -r .id)" --point "$point" --name "$name" --label "tenant=$tenant" | jq -r .id)
    vx machine wait "$id" running >/dev/null; echo "$id"
  done
}

SPIN='while :; do :; done'

# mf_start [FLAG...]: starts the scheduler and waits until it has the machines
MF=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/target/release/majorframe
mf_start() {
  sudo env VIRTAX_API="$VIRTAX_API" VIRTAX_API_KEY="$VIRTAX_API_KEY" "$MF" run "$@" > mf.log 2>&1 &
  for _ in $(seq 50); do [ -s /run/majorframe/status.json ] && return; sleep 0.1; done; cat mf.log; return 1
}
mf_stop() { sudo pkill -TERM -x majorframe; while pgrep -x majorframe >/dev/null; do sleep 0.1; done; }

# by_hand A B: the baseline without Major Frame. Puts the VMMs of these machine ids (spaces between) in one cgroup for
# each tenant, with the same cpu.weight
by_hand() {
  local tenant id
  echo +cpu | sudo tee /sys/fs/cgroup/cgroup.subtree_control >/dev/null
  sudo mkdir -p /sys/fs/cgroup/byhand; echo +cpu | sudo tee /sys/fs/cgroup/byhand/cgroup.subtree_control >/dev/null
  for tenant in a b; do
    sudo mkdir -p "/sys/fs/cgroup/byhand/$tenant"
    for id in $([ $tenant = a ] && echo "$1" || echo "$2"); do
      echo "$id" | sudo tee "/sys/fs/cgroup/byhand/$tenant/cgroup.procs" >/dev/null
    done
  done
}
# new_vmms: the process ids of VMMs that have a machine and were not told of before
new_vmms() {
  local p t
  for p in $(pgrep -x virtax-vmm); do
    grep -qsx virtax-cpu-0 /proc/$p/task/*/comm && ! grep -qx "$p" vmms.known 2>/dev/null && { echo "$p"; echo "$p" >> vmms.known; }
  done; true
}
# had SECONDS "PID..." ...: how many processors each group of VMMs has over that time
had() { sudo python3 "$(dirname "${BASH_SOURCE[0]}")/had.py" "$@"; }
