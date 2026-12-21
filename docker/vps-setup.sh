#!/bin/sh
# Prepare a small Linux server (Ubuntu or Debian) to run a peko with
# Docker Compose: a swapfile, Docker, and this folder's compose files.
# docs/getting-started/RUN_ON_A_SERVER.md, "On a small server".
#
#   curl -fsSL https://raw.githubusercontent.com/peko-labs/peko/master/docker/vps-setup.sh | sudo sh
#
# Safe to run again: each step is skipped when it is already done.
# SWAP_MB sets the swapfile's size (default 1024; 0 for none).
set -eu

SWAP_MB="${SWAP_MB:-1024}"
DIR="${PEKO_DIR:-/opt/peko}"
RAW="https://raw.githubusercontent.com/peko-labs/peko/${PEKO_REF:-master}/docker"

if [ "$(id -u)" -ne 0 ]; then
    echo "run this as root (sudo sh vps-setup.sh)" >&2
    exit 1
fi

# A swapfile: the engine idles small, but a server with 512 MB has little
# room beside the system and Docker. Swap turns a short peak into a slow
# moment instead of a killed engine.
if [ "$SWAP_MB" -gt 0 ] && ! swapon --show=NAME --noheadings | grep -q .; then
    fallocate -l "${SWAP_MB}M" /swapfile 2>/dev/null \
        || dd if=/dev/zero of=/swapfile bs=1M count="$SWAP_MB" status=none
    chmod 600 /swapfile
    mkswap /swapfile >/dev/null
    swapon /swapfile
    grep -q '^/swapfile ' /etc/fstab || echo '/swapfile none swap sw 0 0' >> /etc/fstab
    # Use swap only when memory is nearly gone.
    echo 'vm.swappiness=10' > /etc/sysctl.d/60-peko-swap.conf
    sysctl -q -p /etc/sysctl.d/60-peko-swap.conf
    echo "swap: ${SWAP_MB} MB at /swapfile"
fi

if ! command -v docker >/dev/null 2>&1; then
    curl -fsSL https://get.docker.com | sh
fi

mkdir -p "$DIR"
cd "$DIR"
for file in compose.yml Caddyfile; do
    [ -f "$file" ] || curl -fsSL "$RAW/$file" -o "$file"
done
if [ ! -f .env ]; then
    curl -fsSL "$RAW/.env.example" -o .env
    chmod 600 .env
fi

cat <<DONE

Ready in $DIR. Next:

  1. Point your name (desk.example.com) at this server, and open ports
     80 and 443 in its firewall.
  2. Fill in $DIR/.env: a passphrase, the name, the model and its key.
  3. cd $DIR && docker compose up -d && docker compose logs -f setup

DONE
