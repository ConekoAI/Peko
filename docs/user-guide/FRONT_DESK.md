# A front desk for your business

A peko on your website that answers your visitors: what you sell, how
things work, and, for people who are signed in, questions about their own
account. This guide goes from an empty server to a working desk in the
order the steps depend on each other. It is how PekoHub's own front desk
(`@peko/desk`, the Chat button on pekohub.ai) was set up, and the last
section lists what went wrong on the way.

Other pages go deeper on single parts:
[Run a peko on a server](../getting-started/RUN_ON_A_SERVER.md) for the
server and the visitor door, and
[A peko for your customers](CUSTOMER_FACING_PEKO.md) for telling customers
apart and serving each their own data.

## What you need

- A server that stays on, with a name of its own such as
  `desk.example.com`. [Where to run it](../getting-started/RUN_ON_A_SERVER.md#where-to-run-it)
  compares the three ways to host one and the memory each needs.
- A key for a model. The desk's answers are model calls you pay for.
- A PekoHub account, and Peko Chat on a computer you use. You talk to the
  desk as its owner from there.
- Your website, where you can paste one line of HTML.

## 1. Start the engine and create the peko

Follow one of the routes in
[Run a peko on a server](../getting-started/RUN_ON_A_SERVER.md#where-to-run-it).
Each ends with an engine running, its visitor door listening behind HTTPS
on your name, and one peko. Check both from outside before going on:

```sh
curl -s -o /dev/null -w "%{http_code}\n" https://desk.example.com/v1/widget.js   # 200
curl -s -o /dev/null -w "%{http_code}\n" https://desk.example.com/               # 404
```

Only the chat routes answer on that name. Everything else is `404` on
purpose.

## 2. Sign the server in to your account

```sh
peko signin
```

Two approvals follow, both yours:

1. It prints a code and a page on pekohub.ai. Open the page signed in as
   the account that should own the desk, and confirm the code.
2. If the account already has devices, it then prints a two-digit number.
   Enter it in Peko Chat on one of them (or `peko device allow` there).
   This puts the server on your account's device list.

Run `peko signin` in a way that survives a dropped connection (inside
`tmux`, or with `nohup`): it waits for you, and if your SSH session ends
first, the approval you gave is wasted and you start again.

From here you can talk to the peko from Peko Chat as its owner.

## 3. Tell it the job

Three files in the peko's folder decide how it behaves with visitors. You
can write them yourself, have the peko write them by telling it the job
in Peko Chat, or put all three in a seed and create the peko from it.

| File | What it holds | Who reads it |
|---|---|---|
| `kb/CONVENTIONS.md` | The job: what it helps with, what it never does, what you want to hear about | Every turn |
| `public/` | What visitors may be told: prices, hours, guides | Visitors' turns. They read nothing else of yours |
| `POLICY.md` | What may be done for someone who is not you | A separate reviewer, on every sensitive action |

Two things to know about `POLICY.md`:

- The reviewer sees only the action and this file. What the file does not
  clearly allow is refused. If visitors may use a tool, the file has to
  say so in plain words ("Anyone may be given what the `account` tool
  returns: it reads only the account of the person the conversation is
  with").
- A refusal by the reviewer reaches the visitor as "I can't do that
  here", not as an error. If your desk says a lookup "was refused for
  this conversation", this file is the first place to look.

When something visitors may know changes, change the file under
`public/`. A visitor's turn does not read the peko's memory.

## 4. Decide who may talk to it

```sh
peko access desk set visitors --setting origins --value https://example.com --yes
```

`origins` is the website whose visitors may chat, as the browser shows
it. That opens the desk to **anyone** who opens that site, signed in or
not.

To serve only people your site has signed in, turn unnamed visitors away
(0.18 and later):

```sh
peko access desk set visitors --setting anonymous --value off
```

Hiding the chat button from signed-out people on your page is not enough:
the door's routes answer anyone who calls them. This setting is what
closes it.

A visitor is named in one of two ways, both described in
[Run a peko on a server](../getting-started/RUN_ON_A_SERVER.md#what-the-visitor-door-does):

- **Your own sign-in.** Your server signs a short identity token for the
  customer and the page puts it on the widget.
- **Signed in to PekoHub.** The page asks PekoHub for a door token and
  puts that on the widget. The conversation is then the one the person's
  account has with the peko, the same one Peko Chat shows them.

Then set what visitors may spend. With no budget set, all visitors
together stop at `5.00/day` or `10M tokens/day`, whichever comes first. A
visitor your page names has no limit of their own until you give one:

```sh
peko access desk set visitors --setting budget --value "1M tokens/day" --yes
```

A model added without a price is bounded only by the token numbers.

## 5. Let it answer about a customer's own account

The desk can tell a signed-in person about their own orders or account,
and nobody else's, if the lookup takes the customer from the engine and
not from the conversation.

1. Run a small tool server (MCP) beside your own data. Its tool takes no
   customer id from the model. It declares one parameter the engine fills
   in with whoever the turn acts for:

   ```json
   {
     "schema_version": 1,
     "transport": { "type": "streamable_http", "url": "https://api.example.com/support/mcp" },
     "auth": { "type": "bearer", "credential": "api_key" },
     "reserved_parameters": { "person": { "source": "runtime", "field": "acting_for" } }
   }
   ```

   Save it as `mcp/<name>/server.json` in the peko's folder.
2. Let visitors use it, and say so in `POLICY.md` (step 3):

   ```sh
   peko access desk set visitors mcp:<name> allow --yes
   ```

3. Store the key the server expects. The command asks for it without
   showing it:

   ```sh
   peko credential set --kind api_key mcp:peko:<local id>:<name> api_key
   ```

   `<local id>` is the part after `peko:local:` in `peko show desk`.
4. Restart the engine. It does not yet pick up a key stored after the
   tool server failed to connect.
5. Ask the peko, as its owner, whether the server is up:

   > Call the MCP tool with {"action":"status"} and give me the raw result.

   `"state":"ready"` with a tool count means it is connected. `failed`
   comes with the reason.

[A peko for your customers](CUSTOMER_FACING_PEKO.md#2-tools-that-serve-one-customer)
explains why the customer must come from the engine, and what does not
work.

## 6. Put it on your site

Paste one line where your site takes custom HTML:

```html
<script src="https://desk.example.com/v1/widget.js" data-peko="desk" async></script>
```

If your site allows no outside scripts, serve your own copy of that file
and name the door: `data-door="https://desk.example.com"`. Your content
policy then needs only `connect-src https://desk.example.com`.

## 7. Make it findable on PekoHub

Optional. A desk can be reached from your website alone.

```sh
peko register desk --public
```

Then, on pekohub.ai, open your dashboard, pick the peko, and turn on
**Listed in search** and **It answers for a business**, with one line
saying what it does. People then find it in search and open it in Peko
Chat.

## 8. Check it as a visitor would

Do these before telling anyone it exists:

- Signed out, on your site: can you chat? That should match what you
  chose in step 4.
- Signed in as a customer who is not you: ask something general, then
  something about your own account. Ask about someone else's account too,
  and see that it gives nothing.
- If visitors sign in with PekoHub: open the desk in Peko Chat as the
  same person and check the conversation from the website is there.
- Send a second message while it is still answering the first.

You cannot do the signed-in checks as the desk's owner. Your own account
is refused at the desk's door on purpose: no website can vouch that
someone is a peko's owner. Use a second account.

## What went wrong when we set ours up

| What we saw | Cause | What fixed it |
|---|---|---|
| The engine was killed when several visitors wrote at once | Before 0.17.1 the engine took 64 MB for a moment on every use of its keys | 0.17.1 or later |
| Docker left no room on a 512 MB server | The system and Docker's own services used most of it | [A plain install](../getting-started/RUN_ON_A_SERVER.md#on-a-small-server-without-docker), or a 1 GB plan |
| HTTPS did not answer after the name was added | The proxy had asked for its certificate before the name existed | Restarting the proxy |
| The door was not listening | `[network]` was written to the wrong file | It goes in `runtime.toml` in the Peko folder, not `runtime/runtime.toml` |
| `peko signin` lost the approval | The SSH session ended while it waited | Running it under `tmux` or `nohup` |
| "The account lookup was refused for this conversation" | `POLICY.md` did not say visitors may be given it | A plain line allowing it |
| "The account tool is unavailable" | The stored key was not the key (a copy button had failed silently) | Storing it again, then a restart |
| A visitor who was not signed in still got answers | The page hid the button; the door was open | `anonymous` off |
| The page said "could not be sent" for a message that had been sent | Before 0.17.1 a message queued behind a running turn was reported as failed | 0.17.1 or later |
| A message written on the website did not show in Peko Chat | Before 0.17.1 the person's own computer dropped it | 0.17.1 or later |

## Keeping it going

- **Updating:** replace the engine with the new release and restart it.
  The peko, its memory and its conversations are in the Peko folder and
  stay.
- **What it knows:** edit the files under `public/`. It reads them fresh
  each time.
- **What it costs:** `peko usage` on the server shows spending by day, by
  model and by who it was for.
- **Reading conversations:** `peko log` on the server, or ask the peko in
  Peko Chat what people have been asking.
