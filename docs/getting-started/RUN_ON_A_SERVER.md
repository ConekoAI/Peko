# Run a peko on a server

This runs the Peko runtime in a Docker container, with no desktop app: a
peko that is always on, that you manage from the command line, and that
other people reach through a script you write (a chat service, email, a
web form).

The container is also the sandbox. When a peko works for you it can run
shell commands; in a container those commands run as the container's user
and reach only what the container reaches.

You need Docker and a model API key. Docker is one of three ways to host
a peko: [Where to run it](#where-to-run-it) compares them, with the memory
each needs.

## 1. Get the image

Each release is published as `ghcr.io/peko-labs/peko`, for amd64 and arm64:

```bash
docker pull ghcr.io/peko-labs/peko:0.20
```

Tags: the exact version (`0.20.0`), the version line (`0.20`, which follows
its newest patch) and `latest`. `docker run --rm ghcr.io/peko-labs/peko:0.20
version` prints the version.

To build it yourself instead, from a checkout of this repository:

```bash
docker build -t ghcr.io/peko-labs/peko:0.20 .
```

The first build compiles the runtime and takes a while (about 15 minutes on
a laptop).

## 2. Start the runtime

```bash
docker run -d --name peko \
  -v peko-data:/data \
  -e PEKO_MASTER_PASSPHRASE='choose-a-long-passphrase' \
  --restart unless-stopped \
  ghcr.io/peko-labs/peko:0.20
```

- **`/data`** holds everything: pekos, conversations, keys. Keep it on a
  volume and back it up.
- **The passphrase** encrypts the keys the runtime stores (model API keys
  and its own identity). A container has no OS keychain, so you supply it.
  Use the same one every time. To keep it out of the command line, mount a
  secret and set `PEKO_MASTER_PASSPHRASE_FILE=/run/secrets/<name>` instead.
- Nothing listens on the network. You talk to the runtime with
  `docker exec`, and your service talks to it over HTTP once you turn
  that on (step 5).
- Run one container per `/data` volume. A second runtime on the same
  volume would take the first one's place.

`docker stop peko` shuts the runtime down cleanly; `docker start peko`
brings it back with everything it had.

Check it:

```bash
docker exec peko peko engine status
```

## 3. Add a model

```bash
docker exec peko peko model add --id main \
  --api-format anthropic_messages --base-url https://api.anthropic.com \
  --model <model name> --context-window 200000 --key "$MODEL_API_KEY"
```

## 4. Create a peko from a seed

A seed is one text file with the peko's definition and the files it starts
with. For a peko that serves other people, the seed should carry its rules
for visitors (`ACCESS.toml`, `POLICY.md`) and what it may tell them (for
example `public/faq.md`). See the
[user guide](../user-guide/USERS_GUIDE.md#accesstoml).

[`examples/seeds/customer-desk.seed.toml`](../../examples/seeds/customer-desk.seed.toml)
is one to start from.

```bash
docker cp desk.seed.toml peko:/seeds/desk.seed.toml
docker exec peko peko create desk --model main --seed /seeds/desk.seed.toml --yes
```

`--yes` accepts what the seed brings. Read the seed first: run the same
command without `--yes` to see its setup steps and files.

Talk to it as its owner:

```bash
docker exec peko peko send desk "What can visitors ask you about?"
```

## 5. Let other people reach it

The runtime has no built-in connection to any chat service. A service of
yours (a help desk, a web app, a script reading email) relays each message
in, naming the sender by whatever you know them by: a phone number, an
email address, a ticket number. The peko answers that person as a visitor,
in their own conversation, with only what `ACCESS.toml` gives visitors. It
keeps what it learns about them in that conversation's own folder.

The service reaches the runtime over HTTP with a key. The command line
still works too (see [the end of this step](#or-use-the-command-line)).

### Turn on HTTP

The runtime answers over HTTP only when you say so, and only to a caller
with an API key. Turn on keys and give the address to listen on:

```bash
docker exec peko peko config set enable_api_key true --file /data/runtime/auth_config.toml
docker exec peko peko config set network.http 0.0.0.0:11436 --file /data/runtime.toml
docker exec peko peko config set network.http_hosts '["peko:11436"]' --file /data/runtime.toml
docker restart peko
```

- **`http`** is the address and port. `0.0.0.0` lets other containers
  reach it; `127.0.0.1` keeps it to programs in the same container.
- **`http_hosts`** are the names your service calls the runtime by
  (`http://peko:11436` here). For any address but `127.0.0.1` the runtime
  will not start without it, and it refuses requests sent to any other
  name.
- The runtime will not start with `http` set and API keys off.

Make a key for your service:

```bash
docker exec peko peko auth api-key create --name helpdesk --scopes relay
```

It prints the key once. A `relay` key does only what a relay needs: it
sends a message as a visitor it names (`send_as`), follows what the peko
posts to those visitors (`principal_sent_watch`), and uploads the files
their messages carry. It never speaks as you and reaches nothing else.

A service that must act as you (approve requests, read every
conversation, change settings, fetch files) needs `--scopes owner`
instead. An `owner` key acts as the peko's owner: whoever holds it can do
all of that. Keep any key like a password, and an `owner` key like a root
password: in your service's secret store, never in an image or a
repository. A `read` or `write` key cannot speak as you either; a message
it sends must name a visitor. List keys
with `peko auth api-key list` and revoke one with
`peko auth api-key revoke <key id>`; a revoked key stops working at once.
Keys are made and revoked only from the command line, never over HTTP.

Put the two containers on one Docker network, and do not publish the port
(no `-p 11436:11436`). The connection is not encrypted; it is meant for
the private network between your service and the runtime, not the
internet.

```bash
docker network create peko-net
docker network connect peko-net peko
docker run -d --name helpdesk --network peko-net -e PEKO_KEY=... your-service
```

### Send a visitor's message

Every request is one JSON object, `POST`ed to `/v1/call`, with the key in
the `Authorization` header (never in the URL):

```bash
curl -s http://peko:11436/v1/call \
  -H "Authorization: Bearer $PEKO_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"type": "principal_send", "name": "desk",
       "message": "When are you open?",
       "send_as": {"actor": "visitor:+15550100", "name": "Ada"}}'
```

The answer is the runtime's own reply packet (here `principal_sent`, with
the peko's answer). A request that answers with several packets (a
streamed reply, a watch) comes back as `text/event-stream`, one
`data: <packet>` line per packet; send `Accept: text/event-stream` to
always get that, which you should for anything that runs a long time.
`principal_send_stream` streams the reply as it is written.

The requests are the ones Peko Chat and the command line send. Their
JSON Schema, with every response, is at `GET /v1/schema` (the same file as
[`docs/reference/ipc-schema.json`](../reference/ipc-schema.json)); each
type is marked `stable` (breaks only in a minor version) or `internal`
(may change in any release). A request or an answer is at most
16 MiB. The runtime's own errors come back as an `error` packet with
status 200; status 4xx means the request did not get in (no key or a bad
one, too large, not JSON, too many requests: 100 a minute per key by
default, set in `auth_config.toml` under `[rate_limit]`).

Everything a key does is recorded in the audit log under the key's id
(`peko audit`).

### Files

Files go beside the requests, as bytes. Send one in, then name it in a
message:

```bash
curl -s "http://peko:11436/v1/files?name=receipt.pdf" \
  -H "Authorization: Bearer $PEKO_KEY" \
  -H 'Content-Type: application/octet-stream' --data-binary @receipt.pdf
# {"file":"upload:3f9c…","name":"receipt.pdf","size":48213}

curl -s http://peko:11436/v1/call \
  -H "Authorization: Bearer $PEKO_KEY" -H 'Content-Type: application/json' \
  -d '{"type": "principal_send", "name": "desk", "message": "My receipt",
       "attachments": ["upload:3f9c…"],
       "send_as": {"actor": "visitor:+15550100"}}'
```

A file is at most 20 MB, and a message carries at most 8. The message
copies the file into the peko's workspace and the upload is gone; one no
message used is deleted after an hour, and when the runtime restarts.

A post the peko makes with a file names it in `attachments`, with a
`path`. Fetch it with that path:

```bash
curl -s -G http://peko:11436/v1/files -H "Authorization: Bearer $PEKO_KEY" \
  --data-urlencode "path=/data/pekos/…/attachments/2026-11-24/ab12cd34-chart.png" -o chart.png
```

Only files in a peko's `attachments` folders come back this way. A file
that came from someone on another computer has a `sha256` instead; fetch
it with `?channel=<the conversation's id>&sha256=<digest>`. Both need an
`owner` key; a `relay` key uploads, but does not fetch.

### Messages the peko sends later

Sometimes the peko writes again after its reply: after you approve a
request, or when a check-in comes due. Nothing is waiting for those. A
service follows them with one long request:

```bash
curl -sN http://peko:11436/v1/call \
  -H "Authorization: Bearer $PEKO_KEY" \
  -H 'Content-Type: application/json' -H 'Accept: text/event-stream' \
  -d '{"type": "principal_sent_watch", "name": "desk", "since": "2026-11-24T09:00:00Z"}'
```

It sends one `principal_sent_appended` packet for each post the peko makes,
in any one-to-one conversation, with `heartbeat` packets between:

```json
{"type":"principal_sent_appended","to":"visitor:local:+15550100","channel":"dm_…","message":{"id":"msg_…","text":"…", …}}
```

`to` is whom to deliver it to: `visitor:local:<id>` for the id you sent
with `visitor:<id>`, and `user:local` for your own conversation. The
replies `principal_send` returns show up here too, so a service that
follows this can deliver everything from it; `message.id` stays the same
for the same post. After a restart, `since` first repeats the posts newer
than it.

### Or use the command line

Without HTTP, a script relays a message with `peko send --as`:

```bash
docker exec peko peko send desk --as 'visitor:+15550100' --name 'Ada' \
  "When are you open?"
```

The reply is printed. `docker exec peko peko log desk --sent --json`
prints one line for each post the peko makes, as the watch above does.
`docker exec` needs access to the Docker socket, which is root on the host.

The script can also run in a container of its own that shares the
runtime's volume, with no passphrase and no network between the two:

```bash
docker run --rm --volumes-from peko --entrypoint peko \
  ghcr.io/peko-labs/peko:0.20 send desk --as 'visitor:+15550100' "Hello"
```

Build it on this image (or copy `/opt/peko/bin/peko` into yours), mount
the same `/data` and run as the same user (uid 10001). The command
reaches the runtime through the socket in `/data/run`. That container sees
everything in `/data`: the vault, every conversation, the keys. HTTP with
a key gives a service the same reach without the volume.

Only the peko's owner can send as a visitor: anyone holding an `owner`
key, or who can run `docker exec` on the container. The runtime records
that you vouched for the sender; it does not check who they are.

## On your website

For the whole path in order, from an empty server to a desk that answers
your customers, see [A front desk for your business](../user-guide/FRONT_DESK.md).
This section is the reference for the door itself.

A peko can serve the visitors of your own website: a chat on the page,
with no account and nothing to install for them, and without making the
peko public on PekoHub. The engine has a second door for this, the
**visitor door**. It is separate from the HTTP of step 5, needs no key,
and can only open or continue one conversation between one visitor and
one peko.

You need a server with ports 80 and 443 open, and a name for it.

### Where to run it

The engine itself is small: about 50 MB at rest, and about 155 MB at its
peak (measured with eight visitors writing at once). What differs between
the ways to host it is how much memory everything around it takes, and how
much of the server you look after yourself.

| Route | Memory to get | You look after | Good for |
|---|---|---|---|
| [A container platform](#on-a-container-platform) | 256 to 512 MB | Nothing but the settings | Someone who does not want a server to maintain |
| [Docker Compose on a server](#the-whole-setup-with-docker-compose) | 1 GB or more | The server and Docker | Someone who already rents a server |
| [A plain install on a small server](#on-a-small-server-without-docker) | 512 MB, with a swapfile | The server, a service and a proxy | The cheapest plans |

Whichever you choose, the peko must stay on. A host that stops it when no
one is writing makes it look offline: its connection to PekoHub goes out
from the server, so nothing coming in wakes it, and its check-ins and
nightly memory pass do not run while it is stopped. It also needs a disk
that survives a restart, and there must be only one copy of it running.

On a server of your own, give it a swapfile whatever its size, so a short
peak slows it down instead of stopping the engine.

### The whole setup, with Docker Compose

[`docker/compose.yml`](../../docker/compose.yml) starts the engine, sets up
the first peko, and puts [Caddy](https://caddyserver.com) in front, which
gets the certificate and passes only the visitor door on.

1. **Point a name at the server.** At your domain's registrar, add an `A`
   record for a name such as `desk.example.com` with the server's address.
   It is not your website's own address; a name under it is the usual
   choice.
2. **Fill in the settings.** Copy `docker/.env.example` to `docker/.env`
   and fill in the passphrase, that name (`PEKO_WEB_HOST`), and the model
   (`PEKO_MODEL_PROVIDER`, `PEKO_MODEL`, `PEKO_MODEL_KEY`;
   `peko model providers` lists provider ids).
3. **Start it.**

   ```bash
   docker compose -f docker/compose.yml --env-file docker/.env up -d
   ```

4. **Link the server to your PekoHub account**, so you can talk to the
   peko from Peko Chat or your phone. Sign the server in (it shows a
   code to approve on the PekoHub website):

   ```bash
   docker compose -f docker/compose.yml exec peko peko auth login
   ```

   Then add it to your account's devices. On a computer you already use,
   get a code (`peko device add`, or adding a device in Peko Chat's
   settings) and give it to the server:

   ```bash
   docker compose -f docker/compose.yml exec peko peko device join <code>
   ```

   Signing in alone is not enough: your other devices speak to the server
   as you only once it is on your account's device list.

From here you do not need the server's command line. Tell the peko, in
your own words, what its job is and which website it is for:

> You are the front desk for my bakery at https://bakery.example. Answer
> from this price list, never promise delivery dates, and tell me when
> someone wants a refund.

It writes what visitors may know, sets what they reach and spend, and asks
you to confirm opening itself to that website. Then it gives you one line
to paste into your site (most site builders have a "custom code" or
"embed" box):

```html
<script src="https://desk.example.com/v1/widget.js" data-peko="desk" async></script>
```

### What the visitor door does

| Route | Does |
|---|---|
| `POST /v1/visitor/session` | Body `{"peko": "desk", "name": "Maya"}` (`name` optional), plus `"identity": "<token>"` when your server names a signed-in customer, or `"hub_identity": "<token>"` when PekoHub names the person as one of its accounts. Answers a `token`, whether the visitor is `identified` (and whether as a PekoHub `account`), the peko's shown name and its greeting. Sent with an earlier token, it renews that visitor. |
| `POST /v1/visitor/messages` | Body `{"text": "…"}`, with `Authorization: Bearer <token>`. `202` once the message is in the conversation. |
| `GET /v1/visitor/events?after=<message id>` | `text/event-stream`: `post` for each message in the conversation (first what was posted after `after`), `activity` for who is answering. |
| `GET /v1/visitor/history?limit=<n>&before=<cursor>` | Earlier messages; `before` is the `before` of the previous answer. |
| `GET /v1/widget.js` | The chat widget. |

- Every request but the widget must carry the `Origin` of a website the
  peko lists. A peko that does not exist, one that lists no website, and
  one that does not list the page's website all answer `404` alike.
- The token is kept by the page (the widget uses the browser's local
  storage) and is good for 90 days, renewed on each visit. Same token,
  same conversation: a visitor who comes back finds their conversation.
- A page can say which of your customers the visitor is: with
  `identity_key` in `[visitors]`, your server signs a short token for the
  signed-in customer and the page puts it on the widget
  (`data-identity="<token>"`). The visitor is then `visitor:local:<your id>`,
  the same conversation a `relay` key reaches for them, for as long as
  pages keep naming them. See
  [A peko for your customers](../user-guide/CUSTOMER_FACING_PEKO.md#on-your-website-an-identity-token).
- A page whose visitor is signed in to PekoHub can let them talk as
  themselves. The page asks PekoHub for a door token
  (`POST https://api.pekohub.ai/v1/public/pekos/<owner>/<peko>/door-token`,
  as the signed-in person; the peko must be public) and puts it on the
  widget (`data-hub-identity="<token>"`). The conversation is then the one
  their account has with the peko, `user:hub:<id>`: what they write on
  your page shows in Peko Chat, and what they write in Peko Chat shows on
  your page. The engine checks PekoHub's signature itself; it needs no
  setting, only a server that is signed in to PekoHub. A token naming the
  server's own account is refused: you reach your peko from Peko Chat.
- A site that lets no outside script run can serve its own copy of
  `widget.js` and name the door: `data-door="https://desk.example.com"`.
- A page hiding the widget from people who are not signed in does not
  close the door: anyone can call its routes. To serve only people your
  page names, set `anonymous` to `off` (below).
- No route of step 5 exists on this door, and no key opens it.

To use your own chat instead of the widget, call these routes from your
page.

### Limits

The door faces the internet, and every reply is your money. A peko on a
website has limits even when you set none; change them by telling the
peko, or with `Access` settings on `visitors`:

| Setting | Default | Counts |
|---|---|---|
| `budget_all` | `5.00/day` and `10M tokens/day` | What all visitors together may spend on models. |
| `new_visitors` | `300` a day | New people who may start a conversation. |
| `budget` | `0.50/day` and `1M tokens/day` for an anonymous website visitor | What each visitor may spend. A customer your page names has no default: set one. |
| `anonymous` | `on` | Whether a visitor no one names gets a conversation. `off`: only a visitor your page names (an identity token, or a PekoHub door token) does; anyone else is answered `401` before a model is reached, and the widget tells them to sign in. |

A budget is in dollars (`5/day`) or in tokens (`10M tokens/day`). Dollars
count only what the model's price says: a model added without a price is
bounded by the token numbers alone, so set your own in tokens for such a
model. With none set, both defaults hold and the first one reached stops
the visitors.

When one is reached, visitors are told the peko is busy, nothing is sent
to a model, and you get a request to allow as much again (`peko approvals
<peko>`, or the card in Peko Chat or on your phone).

The door also counts each address across all pekos: 10 new conversations
an hour and 40 messages a minute by default (`[network]
visitor_new_per_hour`, `visitor_messages_per_minute`).

### A server for Docker Compose

Docker's own services take 70 to 100 MB before any container starts, and a
fresh Ubuntu server uses about 230 MB by itself. Get a plan with 1 GB of
memory or more for this route.

`docker/vps-setup.sh` prepares a fresh Ubuntu or Debian server: a 1 GB
swapfile, Docker, and the compose files in `/opt/peko`.

```sh
curl -fsSL https://raw.githubusercontent.com/peko-labs/peko/master/docker/vps-setup.sh | sudo sh
```

Then point your name at the server, open ports 80 and 443 in the host's
firewall (on AWS Lightsail: the instance's **Networking** tab, and attach
a static IP first so the address survives a restart), fill in
`/opt/peko/.env`, and `docker compose up -d`.

### On a small server, without Docker

On a plan with 512 MB, leave Docker out: install the engine as a service
and put a proxy in front. This is how PekoHub's own front desk runs. The
steps are for Ubuntu or Debian, as root.

1. **A swapfile.**

   ```sh
   fallocate -l 1024M /swapfile && chmod 600 /swapfile && mkswap /swapfile && swapon /swapfile
   echo '/swapfile none swap sw 0 0' >> /etc/fstab
   echo 'vm.swappiness=10' > /etc/sysctl.d/60-peko-swap.conf && sysctl -p /etc/sysctl.d/60-peko-swap.conf
   ```

2. **The engine**, from the [latest release](https://github.com/peko-labs/peko/releases/latest)
   (`peko-linux-x86_64.tar.gz`, or `aarch64`), under a user of its own.

   ```sh
   curl -fsSL -o /tmp/peko.tgz https://github.com/peko-labs/peko/releases/latest/download/peko-linux-x86_64.tar.gz
   tar -xzf /tmp/peko.tgz -C /usr/local/bin peko peko-daemon
   useradd --system --home-dir /var/lib/peko --create-home --shell /usr/sbin/nologin peko
   chmod 700 /var/lib/peko && mkdir -p /etc/peko
   ```

3. **The passphrase** that unlocks the engine's keys, in a file only root
   reads. Keep a copy: it cannot be recovered.

   ```sh
   (umask 077; printf "PEKO_MASTER_PASSPHRASE='%s'\n" '<your passphrase>' > /etc/peko/env)
   ```

4. **The service**, `/etc/systemd/system/peko.service`:

   ```ini
   [Unit]
   Description=Peko engine
   After=network-online.target
   Wants=network-online.target

   [Service]
   User=peko
   Group=peko
   Environment=PEKO_HOME=/var/lib/peko
   Environment=HOME=/var/lib/peko
   Environment=PEKO_UNLOCK_METHOD=passphrase
   EnvironmentFile=/etc/peko/env
   ExecStart=/usr/local/bin/peko-daemon
   Restart=on-failure
   RestartSec=5
   NoNewPrivileges=true

   [Install]
   WantedBy=multi-user.target
   ```

5. **The visitor door**, listening only for the proxy on the same server
   (the settings are explained [below](#the-settings-behind-them)):

   ```sh
   as_peko() { runuser -u peko -- env PEKO_HOME=/var/lib/peko HOME=/var/lib/peko "$@"; }
   as_peko peko config set network.visitors "127.0.0.1:11437" --file /var/lib/peko/runtime.toml
   as_peko peko config set network.visitor_hosts '["desk.example.com"]' --file /var/lib/peko/runtime.toml
   as_peko peko config set network.visitor_proxies '["127.0.0.1/32"]' --file /var/lib/peko/runtime.toml
   systemctl daemon-reload && systemctl enable --now peko
   ```

6. **A proxy for HTTPS.** `apt-get install -y caddy`, then
   `/etc/caddy/Caddyfile`, and `systemctl restart caddy`. Caddy gets the
   certificate once your name points at the server and ports 80 and 443
   are open.

   ```
   desk.example.com {
   	@visitors path /v1/visitor/* /v1/widget.js
   	handle @visitors {
   		reverse_proxy 127.0.0.1:11437 {
   			flush_interval -1
   		}
   	}
   	handle {
   		respond "Not found" 404
   	}
   }
   ```

To run `peko` commands against this engine, run them as its user with the
same settings the service has. A small wrapper saves typing; save it as
`/usr/local/bin/desk` and use `sudo desk list`, `sudo desk signin`, and so
on:

```sh
#!/bin/sh
set -eu
[ "$(id -u)" -eq 0 ] || exec sudo "$0" "$@"
set -a; . /etc/peko/env; set +a
exec runuser -u peko -- env PEKO_HOME=/var/lib/peko HOME=/var/lib/peko \
    PEKO_UNLOCK_METHOD=passphrase PEKO_MASTER_PASSPHRASE="$PEKO_MASTER_PASSPHRASE" \
    /usr/local/bin/peko "$@"
```

Then add a model and create the peko as in steps 3 and 4 above
(`sudo desk model add …`, `sudo desk create …`), and sign the server in
(`sudo desk signin`).

There is no container here, so the peko's shell commands run as the `peko`
user on the server itself. Give that user nothing it does not need.

### On a container platform

A platform that runs an image for you (Fly.io, Railway, Render and the
like) needs no server of your own: it starts `ghcr.io/peko-labs/peko`
directly, with no Docker to install, and serves HTTPS itself. It needs to
give the engine:

- **A persistent disk mounted at `/data`.** The image runs as user
  `10001`; if the platform mounts the disk owned by root, the engine
  cannot write to it and stops at start with a message saying so. Change
  the disk's owner in the platform's settings, or start the image as root
  with a command that hands `/data` to that user and then runs
  `peko-entrypoint` as it.
- **One instance, always on.** Turn off scaling to zero and any automatic
  stop when idle, and do not run two copies on one disk.
- **Settings as secrets or variables:** `PEKO_MASTER_PASSPHRASE`, and
  `PEKO_WEB_HOST` set to the name browsers use. With `PEKO_WEB_HOST` set,
  the visitor door listens on port `11437`: point the platform's HTTPS at
  that port and at nothing else.
- **Whose word for the visitor's address is believed.**
  `PEKO_WEB_PROXIES` is a list of the address ranges the platform's own
  proxy connects from (the default covers the private IPv4 ranges).
- **An event stream passed through as it comes**, not buffered.

Then open a shell in the running container to set it up, with the same
variables the compose file uses (`PEKO_MODEL_PROVIDER`, `PEKO_MODEL`,
`PEKO_MODEL_KEY`, `PEKO_NAME`): run `peko-first-run`, then `peko signin`.

We have not yet run a peko this way ourselves; the list above is what the
engine needs, taken from how the image starts.

### The settings behind them

Every route above ends in the same settings, in `runtime.toml`:

```toml
[network]
visitors = "0.0.0.0:11437"                # the visitor door
visitor_hosts = ["desk.example.com"]      # the names it answers to
visitor_proxies = ["172.16.0.0/12"]       # whose X-Forwarded-For is believed
```

The engine does not speak TLS. Put a proxy that does in front, pass it
only `/v1/visitor/*` and `/v1/widget.js`, and do not buffer the event
stream. Never publish the port of step 5.

## 6. Requests that need you

If a visitor's section in `ACCESS.toml` sets `ask_owner = true`, things it
may not do come to you:

```bash
docker exec peko peko approvals desk
docker exec peko peko approve desk <id>      # add --always to allow it from now on
docker exec peko peko deny desk <id>
```

With `ask_owner = false` (the default), they are refused and nothing waits.

## Several people on one server

`docker/peko-host.sh` hosts pekos for people you know, on one Ubuntu or
Debian server. A peko runs shell commands, so nobody shares an engine:
everyone gets an engine, a container and a 3 GB disk of their own. The
containers run under [gVisor](https://gvisor.dev), reach the internet but
not the server or each other, and open no ports. Engines from 0.20.0 and
earlier do not answer commands under gVisor.

```sh
sudo ./peko-host.sh setup         # once; installs itself as peko-host
sudo peko-host add mina           # asks for a model key, then prints a phone code
sudo peko-host list
```

The model key comes from OpenRouter and must have a monthly limit there:
a peko can read its own key, so that limit is the one that holds. Mina
signs in to PekoHub on their phone, approves the link `add` shows, and types
the code under **Use a code instead**.

An idle peko takes about 80 MB of memory. On a small server, set a lower
limit for each container before `setup`, for example `PEKO_MEMORY_MB=768`
in `/etc/peko-host.env`. For nightly backups, fill in
`/srv/peko-host/backup.env`.

Whoever runs the server can read everything on it. Tell people so before
they join.

## Updating

Pull the new image, then replace the container. The data stays in the
volume.

```bash
docker pull ghcr.io/peko-labs/peko:0.20
docker stop peko && docker rm peko
# run the same `docker run` as in step 2
```

With Compose: `docker compose -f docker/compose.yml --env-file docker/.env
pull`, then `up -d` again.

`peko update` replaces the program on a computer where Peko is installed
directly; it does not restart a running engine, and it is not how a
container is updated.

## What the container does and does not protect

- A peko's shell commands run inside the container, as an unprivileged
  user (uid 10001). They cannot reach the host beyond what you mount.
- The container reaches the network. A peko working for you can fetch and
  send what the container can.
- An MCP server you connect holds its own credentials. `ACCESS.toml`
  decides which servers a visitor's conversation may use; it does not limit
  what a server does with its key.
- Run one container per business or per person. Pekos in the same runtime
  share its user and its `/data`.
