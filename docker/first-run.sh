#!/bin/sh
# One-time setup of a new server, run by the `setup` service of
# docker/compose.yml beside a running engine (same /data volume).
#
# It adds the model and creates the first peko, once: when /data already
# has a peko it does nothing. Everything after this is done by talking
# to the peko.
set -eu

wait_for_engine() {
    i=0
    until peko engine status >/dev/null 2>&1; do
        i=$((i + 1))
        if [ "$i" -gt 60 ]; then
            echo "peko: the engine did not come up; see 'docker compose logs peko'" >&2
            exit 1
        fi
        sleep 1
    done
}

wait_for_engine

if [ -n "$(peko list --json 2>/dev/null | tr -d '[]{} \n')" ]; then
    echo "peko: this server already has a peko; nothing to set up."
    exit 0
fi

: "${PEKO_MODEL_PROVIDER:?set PEKO_MODEL_PROVIDER in .env (see 'peko model providers')}"
: "${PEKO_MODEL:?set PEKO_MODEL in .env, the model name as the provider calls it}"
: "${PEKO_MODEL_KEY:?set PEKO_MODEL_KEY in .env, your API key for that provider}"
name="${PEKO_NAME:-desk}"

peko model add --id main --provider "$PEKO_MODEL_PROVIDER" \
    --model "$PEKO_MODEL" --key "$PEKO_MODEL_KEY"

if [ -n "${PEKO_SEED:-}" ]; then
    peko create "$name" --model main --seed "$PEKO_SEED" --yes
else
    peko create "$name" --model main
fi

cat <<DONE

peko: '$name' is ready.

Next, link this server to your PekoHub account so you can talk to the
peko from Peko Desktop or your phone. Two commands:

    docker compose exec peko peko auth login
    docker compose exec peko peko device join <code>

The first shows a code to approve on the PekoHub website. The <code> for
the second comes from a computer you already use: run "peko device add"
there, or add a device in Peko Desktop's settings.

DONE
