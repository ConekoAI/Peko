#!/bin/bash
# Host pekos for several people on one Linux server (Ubuntu or Debian).
#
#   sudo ./peko-host.sh setup         prepare a new server
#   sudo peko-host add <name>         a new person: container, peko, sign-in
#   sudo peko-host code <name>        a one-time code that adds their phone
#   sudo peko-host list               who is here, and what they use
#   sudo peko-host update             move everyone to the newest Peko
#   sudo peko-host backup             back everyone up now
#   sudo peko-host remove <name>      delete a person and all their data
#
# Everyone gets an engine, a container and a disk of their own. A peko
# runs shell commands, so the container is what keeps people apart: it
# runs under gVisor, with limits, and reaches the internet but neither
# the server nor the other containers.
set -euo pipefail

# Settings for this server, such as PEKO_MEMORY_MB=768 on a small one.
# shellcheck disable=SC1091
if [ -f /etc/peko-host.env ]; then . /etc/peko-host.env; fi

ROOT="${PEKO_HOST_ROOT:-/srv/peko-host}"
IMAGE="${PEKO_IMAGE:-ghcr.io/peko-labs/peko:latest}"
DISK_MB="${PEKO_DISK_MB:-3072}"
MEMORY_MB="${PEKO_MEMORY_MB:-1536}"
CPUS="${PEKO_CPUS:-1}"
SWAP_MB="${PEKO_SWAP_MB:-4096}"

# The model everyone starts with, through OpenRouter, and its price in US$
# per million tokens. The engine needs the price to count a peko's spend.
MODEL="${PEKO_MODEL:-openai/gpt-6-luna}"
LUNA_PRICE='{"input_per_million":0.10,"output_per_million":0.50,"cache_read_per_million":0.01,"cache_write_per_million":0.125}'
PRICE="${PEKO_MODEL_PRICE:-$LUNA_PRICE}"
# The peko stops itself here and says so. The key's own limit, a little
# higher, is the one a shell command cannot get around.
BUDGET_USD="${PEKO_BUDGET_USD:-4.50}"
HELLO="${PEKO_HELLO:-Hello!}"
MAX_KEY_USD="${PEKO_MAX_KEY_USD:-20}"

OPENROUTER="${PEKO_OPENROUTER_URL:-https://openrouter.ai/api/v1}"
NETWORK=peko-host
BRIDGE=br-peko
PEKO_UID=10001

die() { echo "peko-host: $*" >&2; exit 1; }
say() { echo "==> $*"; }

need_root() { [ "$(id -u)" -eq 0 ] || die "run this as root (sudo)"; }
need_setup() { [ -f "$ROOT/resolv.conf" ] || die "run 'peko-host setup' first"; }

# A name becomes a container, a file and a folder: keep it plain.
check_name() {
    [[ "${1:-}" =~ ^[a-z][a-z0-9-]{0,30}$ ]] \
        || die "give a name of small letters, digits and dashes, starting with a letter"
}
exists() { [ -f "$ROOT/secrets/$1" ]; }
need_person() { check_name "${1:-}"; exists "$1" || die "nobody called '$1' here (see 'peko-host list')"; }
people() {
    local file
    for file in "$ROOT"/secrets/*; do
        if [ -f "$file" ]; then basename "$file"; fi
    done
}

# ── The server ──────────────────────────────────────────────────────

install_packages() {
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -q
    apt-get install -y -q ca-certificates curl gnupg jq iptables restic e2fsprogs unattended-upgrades
    command -v docker >/dev/null 2>&1 || curl -fsSL https://get.docker.com | sh

    if ! command -v runsc >/dev/null 2>&1; then
        curl -fsSL https://gvisor.dev/archive.key \
            | gpg --dearmor --yes -o /usr/share/keyrings/gvisor-archive-keyring.gpg
        echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/gvisor-archive-keyring.gpg] https://storage.googleapis.com/gvisor/releases release main" \
            > /etc/apt/sources.list.d/gvisor.list
        apt-get update -q
        apt-get install -y -q runsc
    fi
    if ! docker info --format '{{json .Runtimes}}' | grep -q '"runsc"'; then
        runsc install
        systemctl restart docker
    fi
}

make_swap() {
    [ "$SWAP_MB" -gt 0 ] || return 0
    if swapon --show=NAME --noheadings | grep -q .; then return 0; fi
    fallocate -l "${SWAP_MB}M" /swapfile
    chmod 600 /swapfile
    mkswap /swapfile >/dev/null
    swapon /swapfile
    grep -q '^/swapfile ' /etc/fstab || echo '/swapfile none swap sw 0 0' >> /etc/fstab
}

make_network() {
    docker network inspect "$NETWORK" >/dev/null 2>&1 || docker network create \
        --opt com.docker.network.bridge.name="$BRIDGE" \
        --opt com.docker.network.bridge.enable_icc=false \
        "$NETWORK" >/dev/null

    # Docker's own resolver does not work under gVisor on such a network
    # (gvisor.dev/docs/user_guide/faq), so containers ask public ones.
    printf 'nameserver 1.1.1.1\nnameserver 8.8.8.8\n' > "$ROOT/resolv.conf"
    chmod 644 "$ROOT/resolv.conf"
}

# Run at each start of Docker, which rebuilds its rules.
firewall() {
    iptables -N PEKO-HOST 2>/dev/null || iptables -F PEKO-HOST
    # Private and special addresses: other containers, the server's own
    # network, and the address clouds answer with a server's secrets.
    local net
    for net in 10.0.0.0/8 172.16.0.0/12 192.168.0.0/16 169.254.0.0/16 100.64.0.0/10 127.0.0.0/8; do
        iptables -A PEKO-HOST -d "$net" -j DROP
    done
    # No mail straight from a peko: one spammer would block the server.
    iptables -A PEKO-HOST -p tcp --dport 25 -j DROP
    iptables -A PEKO-HOST -j RETURN

    iptables -C DOCKER-USER -i "$BRIDGE" -j PEKO-HOST 2>/dev/null \
        || iptables -I DOCKER-USER -i "$BRIDGE" -j PEKO-HOST
    # Nothing in a container may open a connection to the server itself,
    # by any of its addresses.
    local tool
    for tool in iptables ip6tables; do
        "$tool" -C INPUT -i "$BRIDGE" -j DROP 2>/dev/null \
            || "$tool" -I INPUT -i "$BRIDGE" -j DROP
    done
}

install_units() {
    install -m 755 "$0" /usr/local/sbin/peko-host
    cat > /etc/systemd/system/peko-host-firewall.service <<'UNIT'
[Unit]
Description=Keep hosted pekos away from the server and each other
After=docker.service
Requires=docker.service
PartOf=docker.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/sbin/peko-host firewall

[Install]
WantedBy=docker.service
UNIT
    cat > /etc/systemd/system/peko-host-backup.service <<'UNIT'
[Unit]
Description=Back up hosted pekos
After=network-online.target
Wants=network-online.target

[Service]
Type=oneshot
ExecStart=/usr/local/sbin/peko-host backup
UNIT
    cat > /etc/systemd/system/peko-host-backup.timer <<'UNIT'
[Unit]
Description=Back up hosted pekos every night

[Timer]
OnCalendar=*-*-* 18:00:00 UTC
RandomizedDelaySec=20m
Persistent=true

[Install]
WantedBy=timers.target
UNIT
    systemctl daemon-reload
    systemctl enable --now peko-host-firewall.service peko-host-backup.timer
    systemctl restart peko-host-firewall.service
}

setup() {
    need_root
    command -v apt-get >/dev/null 2>&1 || die "this needs Ubuntu or Debian"
    mkdir -p "$ROOT"/{people,disks,secrets}
    chmod 711 "$ROOT" "$ROOT/people"
    chmod 700 "$ROOT/disks" "$ROOT/secrets"
    say "Installing Docker, gVisor and the backup tool"
    install_packages
    make_swap
    make_network
    install_units
    if [ ! -f "$ROOT/backup.env" ]; then
        cat > "$ROOT/backup.env" <<'ENV'
# Where backups go. Fill in all four and run: peko-host backup
# RESTIC_REPOSITORY for Cloudflare R2:
#   s3:https://<account id>.r2.cloudflarestorage.com/<bucket>
# RESTIC_PASSWORD encrypts the backups. Keep a copy somewhere else:
# without it nobody can read them.
RESTIC_REPOSITORY=
RESTIC_PASSWORD=
AWS_ACCESS_KEY_ID=
AWS_SECRET_ACCESS_KEY=
ENV
        chmod 600 "$ROOT/backup.env"
    fi
    say "Fetching Peko ($IMAGE)"
    docker pull -q "$IMAGE" >/dev/null
    say "Checking that gVisor runs, and that a container cannot reach the server"
    docker run --rm --runtime runsc --entrypoint true "$IMAGE" || die "gVisor does not run here"
    check_walls
    cat <<DONE

Ready. Next:
  1. Fill in $ROOT/backup.env, then run: peko-host backup
  2. Add someone: peko-host add <name>
DONE
}

# From inside a container: the internet answers, the server does not.
check_walls() {
    local gateway
    gateway="$(docker network inspect "$NETWORK" --format '{{(index .IPAM.Config 0).Gateway}}')"
    in_net() {
        docker run --rm --runtime runsc --network "$NETWORK" \
            -v "$ROOT/resolv.conf:/etc/resolv.conf:ro" --entrypoint curl "$IMAGE" "$@"
    }
    in_net -sS -o /dev/null -m 15 https://api.pekohub.ai/v1/meta \
        || die "a container cannot reach PekoHub; check the server's network"
    # Exit 28 is a timeout: the packets were dropped. Anything else means
    # the server answered, if only to refuse.
    local code=0
    in_net -s -o /dev/null -m 5 "http://$gateway:22" || code=$?
    [ "$code" -eq 28 ] || die "a container can reach the server ($gateway); not safe to add anyone"
}

# ── One person ──────────────────────────────────────────────────────

# A disk of their own, so nobody can fill the server's. Its space is
# taken now: 'add' fails when the server has no room, not someone's peko.
make_disk() {
    local name="$1" disk="$ROOT/disks/$1.img" dir="$ROOT/people/$1"
    fallocate -l "${DISK_MB}M" "$disk"
    chmod 600 "$disk"
    mkfs.ext4 -q -m 0 "$disk"
    mkdir -p "$dir"
    # Unmounted, the folder is root's and empty: an engine started
    # without its disk stops instead of starting over as a new one.
    chmod 700 "$dir"
    echo "$disk $dir ext4 loop,nosuid,nodev,nofail,x-systemd.before=docker.service 0 2" >> /etc/fstab
    systemctl daemon-reload
    mount "$dir"
    mkdir -p "$dir/data" "$dir/home"
    chown "$PEKO_UID:$PEKO_UID" "$dir" "$dir/data" "$dir/home"
}

start_container() {
    local name="$1" dir="$ROOT/people/$1"
    mountpoint -q "$dir" || die "the disk of '$name' is not mounted (mount $dir)"
    # The image's health check starts a process in every container twice a
    # minute; Docker's restart policy already covers an engine that stops.
    docker run -d --name "peko-$name" --hostname "$name" \
        --runtime runsc --network "$NETWORK" \
        --restart unless-stopped --no-healthcheck \
        --memory "${MEMORY_MB}m" --memory-swap "$((MEMORY_MB * 2))m" \
        --cpus "$CPUS" --pids-limit 512 \
        --cap-drop ALL --security-opt no-new-privileges \
        --read-only --tmpfs /tmp:size=256m,mode=1777 \
        --log-opt max-size=5m --log-opt max-file=2 \
        -v "$dir/data:/data" -v "$dir/home:/home/peko" \
        -v "$ROOT/secrets/$name:/run/secrets/peko:ro" \
        -v "$ROOT/resolv.conf:/etc/resolv.conf:ro" \
        -e PEKO_MASTER_PASSPHRASE_FILE=/run/secrets/peko \
        "$IMAGE" >/dev/null
}

wait_for_engine() {
    local i
    for ((i = 0; i < 20; i++)); do
        # It succeeds without an engine too, so read what it says. Peko 0.20.0
        # and older never answer under gVisor: do not wait for them.
        if timeout 5 docker exec "peko-$1" peko engine status 2>/dev/null | grep -q '✅ Running'; then
            return 0
        fi
        sleep 1
    done
    docker logs --tail 20 "peko-$1" >&2 || true
    die "the engine of '$1' did not start"
}

# Ask OpenRouter about the key. One without a monthly limit is refused:
# a peko's shell can read its own key, so the limit is the real cap.
check_key() {
    local answer
    answer="$(printf 'header = "Authorization: Bearer %s"\n' "$1" \
        | curl -fsS -m 20 --config - "$OPENROUTER/key")" || die "OpenRouter does not accept that key"
    jq -e --argjson max "$MAX_KEY_USD" \
        '.data | .limit != null and .limit > 0 and .limit <= $max and .limit_reset == "monthly"' \
        >/dev/null <<<"$answer" \
        || die "give the key a monthly limit of \$$MAX_KEY_USD or less on openrouter.ai, then try again"
}

add() {
    need_root; need_setup
    local name="${1:-}" key="${OPENROUTER_KEY:-}"
    check_name "$name"
    if exists "$name"; then
        die "'$name' is already here. For a new phone code: peko-host code $name"
    fi
    if [ -z "$key" ]; then
        read -rsp "OpenRouter key for $name (it is not shown): " key
        echo
    fi
    [[ "$key" =~ ^[A-Za-z0-9_-]+$ ]] || die "that does not look like a key"
    check_key "$key"

    say "Making a ${DISK_MB} MB disk and a container for $name"
    [ ! -e "$ROOT/disks/$name.img" ] || die "$ROOT/disks/$name.img is left from before; look at it first"
    # First, so that 'remove' can clean up whatever fails after it.
    (umask 077; head -c 32 /dev/urandom | base64 > "$ROOT/secrets/$name")
    chown "$PEKO_UID:$PEKO_UID" "$ROOT/secrets/$name"
    make_disk "$name"
    start_container "$name"
    wait_for_engine "$name"
    # Through the environment, so the key is in no process list here.
    # shellcheck disable=SC2016 # expanded in the container
    PEKO_KEY="$key" docker exec -e PEKO_KEY "peko-$name" sh -c \
        'exec peko model add --id main --provider openrouter --model "$1" --spec "$2" --key "$PEKO_KEY"' \
        sh "$MODEL" "$(jq -nc --argjson p "$PRICE" \
            '{image_input:true,tool_support:"function_calling",streaming:true,thinking:"optional",json_mode:true,pricing:$p}')" \
        || die "the model was not added. Clean up with: peko-host remove $name"
    finish "$name"
}

# The steps that need the person. Each is skipped once done, so this can
# run again after someone was too slow.
finish() {
    local name="$1"
    # 'peko device list' succeeds signed out too; on_list says if it is.
    if [ "$(docker exec "peko-$name" peko --json device list | jq -r .on_list)" != true ]; then
        say "Send $name the link below. They open it on their phone, signed in to PekoHub, and approve."
        docker exec "peko-$name" peko signin \
            || die "not signed in. Try again with: peko-host code $name"
    fi
    if [ "$(docker exec "peko-$name" peko list --json | jq length)" -eq 0 ]; then
        say "Creating the peko"
        docker exec "peko-$name" peko create "$name" --model main --yes --detach
        docker exec "peko-$name" peko quota set "$name" --cycle monthly --budget "$BUDGET_USD" >/dev/null
    fi
    # The app lists conversations and cannot start the first one with a peko,
    # so start it here, as its owner. This also shows that the key works.
    if [ ! -f "$ROOT/people/$name/greeted" ]; then
        say "Saying hello, so the peko shows in $name's app"
        docker exec "peko-$name" peko send "$name" "$HELLO" --wait \
            || die "the peko did not answer. Check the key and its credit, then: peko-host code $name"
        touch "$ROOT/people/$name/greeted"
    fi
    local shown
    shown="$(docker exec "peko-$name" peko --json device add)" || die "could not make a phone code"
    cat <<DONE

Phone code for $name:   $(jq -r .code <<<"$shown")
It works once, until $(jq -r .expires_at <<<"$shown").
In the Peko app they sign in, tap "Use a code instead" and type it.
Too late? Get another: peko-host code $name
DONE
}

code() { need_root; need_setup; need_person "${1:-}"; finish "$1"; }

list() {
    need_root; need_setup
    printf '%-20s %-12s %-12s %s\n' NAME STATE MEMORY DISK
    local name state memory
    for name in $(people); do
        state="$(docker inspect -f '{{.State.Status}}' "peko-$name" 2>/dev/null || echo missing)"
        memory="$(docker stats --no-stream --format '{{.MemUsage}}' "peko-$name" 2>/dev/null | cut -d/ -f1 || true)"
        printf '%-20s %-12s %-12s %s\n' "$name" "$state" "${memory:--}" \
            "$(df -h --output=used,size "$ROOT/people/$name" | tail -1 | xargs)"
    done
}

update() {
    need_root; need_setup
    docker pull -q "$IMAGE" >/dev/null
    local name
    for name in $(people); do
        say "Restarting $name on the new version"
        docker stop -t 60 "peko-$name" >/dev/null 2>&1 || true
        docker rm "peko-$name" >/dev/null 2>&1 || true
        start_container "$name"
        wait_for_engine "$name"
    done
}

backup() {
    need_root; need_setup
    set -a
    # shellcheck disable=SC1091
    . "$ROOT/backup.env"
    set +a
    [ -n "${RESTIC_REPOSITORY:-}" ] && [ -n "${RESTIC_PASSWORD:-}" ] \
        || die "fill in $ROOT/backup.env first; nobody is backed up yet"
    restic cat config >/dev/null 2>&1 || restic init
    # The engine writes each file whole or appends to it, so a copy taken
    # while it runs is as good as one after a power cut.
    restic backup --quiet "$ROOT/people" "$ROOT/secrets"
    restic forget --quiet --keep-daily 7 --keep-weekly 4 --prune
    say "Backed up"
}

remove() {
    need_root; need_setup; need_person "${1:-}"
    local name="$1" dir="$ROOT/people/$1" typed
    echo "This deletes $name's pekos, conversations and files from this server. It cannot be undone here."
    read -rp "Type $name to go on: " typed
    [ "$typed" = "$name" ] || die "nothing was deleted"
    docker stop -t 60 "peko-$name" >/dev/null 2>&1 || true
    docker rm "peko-$name" >/dev/null 2>&1 || true
    if mountpoint -q "$dir"; then umount "$dir"; fi
    # Names have no characters that mean anything to sed.
    sed -i "\\#^$ROOT/disks/$name\\.img #d" /etc/fstab
    systemctl daemon-reload
    if [ -d "$dir" ]; then rmdir "$dir"; fi
    rm -f "$ROOT/disks/$name.img" "$ROOT/secrets/$name"
    cat <<DONE
$name is gone from this server. Still to do:
  - delete their key on openrouter.ai
  - they remove this server from their devices in the Peko app
Backups keep their data for up to four weeks.
DONE
}

case "${1:-}" in
    setup|update|backup|list|firewall) "$1" ;;
    add|code|remove) "$1" "${2:-}" ;;
    *) sed -n '2,10s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
