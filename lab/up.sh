#!/usr/bin/env bash
# Installs a single-node virtax cluster on the GitHub-hosted runner this runs on.
set -euo pipefail
mkdir -p "$HOME/virtax-one" && cd "$HOME/virtax-one"
CARD=$(ip route get 1.1.1.1 | sed -n 's/.* dev \([^ ]*\).*/\1/p')
ADDR=$(ip -4 -o addr show dev "$CARD" | awk '{print $4}' | cut -d/ -f1 | head -1)
echo "card=$CARD addr=$ADDR user=$(whoami)"

# virtax-install reaches its host over SSH, so let this runner reach itself.
mkdir -p ~/.ssh && chmod 700 ~/.ssh
[ -f ~/.ssh/id_ed25519 ] || ssh-keygen -q -t ed25519 -N '' -f ~/.ssh/id_ed25519
cat ~/.ssh/id_ed25519.pub >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys
chmod go-w "$HOME"
command -v sshd >/dev/null || sudo apt-get install -y -qq openssh-server
sudo systemctl start ssh
ssh-keyscan -H "$ADDR" >> ~/.ssh/known_hosts 2>/dev/null
ssh -o BatchMode=yes "$(whoami)@$ADDR" 'sudo -n true && echo ssh-sudo-ok'

curl -fsSL https://storage.googleapis.com/virtax-releases/install-virtax-install.sh | sh
cat > cluster.toml <<T
[cluster]
ssh = "$(whoami)@$ADDR"
at = "$ADDR"
name_servers = ["1.1.1.1", "8.8.8.8"]
[[cluster.ranges]]
name = "ports"
use = "ports"
blocks = ["$ADDR/32"]
only = [{ from = 30000, to = 32767 }]
[[cluster.ranges]]
name = "hosts"
use = "hosts"
blocks = ["$ADDR/32"]
[cluster.worker]
outside = "$CARD"
[[control]]
name = "ctl-0"
[[worker]]
name = "worker-0"
[worker.storage.pools.local]
file = "${POOL_FILE:-/var/lib/virtax/pool.img}"
size = "${POOL_SIZE:-32GiB}"
[[ingress]]
name = "ingress-0"
addresses = ["$ADDR"]
T
./virtax-install up cluster.toml --dry-run
time ./virtax-install up cluster.toml
curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
KEY=$(cat .virtax-state/api-key)
echo "::add-mask::$KEY"
{
  echo "VIRTAX_API=$ADDR"
  echo "HOST_ADDR=$ADDR"
  echo "VIRTAX_API_KEY=$KEY"
} >> "${GITHUB_ENV:-/dev/null}"
echo "$HOME/.local/bin" >> "${GITHUB_PATH:-/dev/null}"
