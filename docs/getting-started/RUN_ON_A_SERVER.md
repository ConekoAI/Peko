# Run a peko on a server

This runs the Peko runtime in a Docker container, with no desktop app: a
peko that is always on, that you manage from the command line, and that
other people reach through a script you write (a chat service, email, a
web form).

The container is also the sandbox. When a peko works for you it can run
shell commands; in a container those commands run as the container's user
and reach only what the container reaches.

You need Docker and a model API key.

## 1. Get the image

Each release is published as `ghcr.io/conekoai/peko`, for amd64 and arm64:

```bash
docker pull ghcr.io/conekoai/peko:0.17
```

Tags: the exact version (`0.17.0`), the version line (`0.17`, which follows
its newest patch) and `latest`. `docker run --rm ghcr.io/conekoai/peko:0.17
version` prints the version.

To build it yourself instead, from a checkout of this repository:

```bash
docker build -t ghcr.io/conekoai/peko:0.17 .
```

The first build compiles the runtime and takes a while (about 15 minutes on
a laptop).

## 2. Start the runtime

```bash
docker run -d --name peko \
  -v peko-data:/data \
  -e PEKO_MASTER_PASSPHRASE='choose-a-long-passphrase' \
  --restart unless-stopped \
  ghcr.io/conekoai/peko:0.17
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
  ghcr.io/conekoai/peko:0.17 send desk --as 'visitor:+15550100' "Hello"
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

A peko can serve the visitors of your own website: a chat on the page,
with no account and nothing to install for them, and without making the
peko public on PekoHub. The engine has a second door for this, the
**visitor door**. It is separate from the HTTP of step 5, needs no key,
and can only open or continue one conversation between one visitor and
one peko.

You need a server with ports 80 and 443 open, and a name for it.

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

### On a small server

The engine idles at about 50 MB and needs little CPU, so the smallest
plan of most hosts is enough for one peko (512 MB of memory; measured
with eight visitors writing at once). Give such a server a swapfile, so a
short peak slows it down instead of stopping the engine.

`docker/vps-setup.sh` prepares a fresh Ubuntu or Debian server: a 1 GB
swapfile, Docker, and the compose files in `/opt/peko`.

```sh
curl -fsSL https://raw.githubusercontent.com/ConekoAI/Peko/master/docker/vps-setup.sh | sudo sh
```

Then point your name at the server, open ports 80 and 443 in the host's
firewall (on AWS Lightsail: the instance's **Networking** tab, and attach
a static IP first so the address survives a restart), fill in
`/opt/peko/.env`, and `docker compose up -d`.

### Without Compose

The settings behind it, in `runtime.toml`:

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

## Updating

Pull the new image, then replace the container. The data stays in the
volume.

```bash
docker pull ghcr.io/conekoai/peko:0.17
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
