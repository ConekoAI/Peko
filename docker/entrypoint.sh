#!/bin/sh
# Container entrypoint.
#
#   (no arguments)    run the engine in the foreground
#   anything else     run it as a `peko` command and exit
#                     (`docker run --rm peko version`)
#
# Only the bare form starts an engine. `engine status` and the like are
# commands: a second engine on the same /data would take the first one's
# place.
set -eu

if [ "$#" -gt 0 ]; then
    if [ "$1" = "peko" ]; then
        shift
    fi
    exec peko "$@"
fi

if [ -z "${PEKO_MASTER_PASSPHRASE:-}" ] && [ -z "${PEKO_MASTER_PASSPHRASE_FILE:-}" ]; then
    cat >&2 <<'EOF'
peko: no passphrase for the vault.

A container has no OS keychain, so the keys this runtime holds (model API
keys, its own identity) are encrypted with a passphrase you give it. Set
one of:

  -e PEKO_MASTER_PASSPHRASE=<passphrase>
  -e PEKO_MASTER_PASSPHRASE_FILE=/run/secrets/<name>   (a mounted secret)

Use the same one every time: it unlocks what is stored in /data.
EOF
    exit 78
fi

if [ ! -w "${PEKO_HOME:-/data}" ]; then
    echo "peko: ${PEKO_HOME:-/data} is not writable by uid $(id -u). Mount a volume the container's user (10001) can write." >&2
    exit 73
fi

# The passphrase from a secret file, for the engine itself.
if [ -z "${PEKO_MASTER_PASSPHRASE:-}" ]; then
    if [ ! -r "$PEKO_MASTER_PASSPHRASE_FILE" ]; then
        echo "peko: cannot read PEKO_MASTER_PASSPHRASE_FILE ($PEKO_MASTER_PASSPHRASE_FILE)" >&2
        exit 78
    fi
    PEKO_MASTER_PASSPHRASE="$(cat "$PEKO_MASTER_PASSPHRASE_FILE")"
    export PEKO_MASTER_PASSPHRASE
fi

# A website's visitors (docs/getting-started/RUN_ON_A_SERVER.md, "On your
# website"): with PEKO_WEB_HOST set, the visitor door listens for the
# proxy in front of it and answers only to that name. Without it the
# door stays as the config file has it (off, unless you turned it on).
if [ -n "${PEKO_WEB_HOST:-}" ]; then
    config="${PEKO_HOME:-/data}/runtime.toml"
    proxies="${PEKO_WEB_PROXIES:-[\"10.0.0.0/8\", \"172.16.0.0/12\", \"192.168.0.0/16\"]}"
    peko config set network.visitors "0.0.0.0:11437" --file "$config" >/dev/null
    peko config set network.visitor_hosts "[\"$PEKO_WEB_HOST\"]" --file "$config" >/dev/null
    peko config set network.visitor_proxies "$proxies" --file "$config" >/dev/null
fi

# The engine itself, not `peko engine start`: it is the process that
# handles SIGTERM, so `docker stop` shuts it down cleanly.
exec /opt/peko/bin/peko-daemon
