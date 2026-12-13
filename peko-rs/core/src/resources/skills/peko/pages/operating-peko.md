---
description: Running Peko for your owner from the command line, by task; making a peko (from a seed or from you), who reaches a peko, groups, models and keys, quota, phones and computers, the network; and which commands to ask about first
audience: owner
---

# Operating Peko for your owner

`peko` is the command line; you run it with `Bash`, as your owner. This page says which command does what. For the exact flags, run `peko <command> --help`, which is always right for the installed version. If `command -v peko` finds nothing, the command line is not installed.

## Ask first

Some commands change who can reach what, spend money, or cannot be undone. The engine does not hold them; every command you run is in your ledger. Unless your owner said otherwise, show them the exact command and what it will do with `Ask`, and run it on their yes. Their asking for the result ("make a peko for my sister", "publish it") is not that yes: the yes is their answer to the question that shows the command. These are:

- `peko create`, `peko remove`, `peko rename`, `peko import`
- `peko permit`, `peko revoke`, `peko invite`, `peko register`, and any change to `ACCESS.toml` or `POLICY.md`
- `peko model add`, `peko credential` (any change), `peko quota set`
- `peko device requests`, `peko device allow`, `peko device decline`, `peko device stop-reset`, `peko device add`, `peko device join`, `peko device remove`, `peko device recovery-key`
- `peko network mode`, `peko signin`, `peko signout`, `peko auth login`
- `peko seed publish`: page `seeds` says what goes in the question

`peko engine stop` and `peko engine restart` end the engine you run inside, and your turn with it, halfway. They are your owner's to run, and so is `peko update`.

Reading commands (`list`, `show`, `status`, `log`, `audit`) change nothing.

## By task

**Make a peko.**
- From a seed file: `peko create <name> -s <file>`. The new peko is created, owned by your owner, and its first turn starts. A seed with setup steps or files prints them and asks; `--yes` accepts them unread. `--model <id>` picks its model when the seed names none (`peko model list`). `--detach` returns without waiting for its first turn.
- Like you ("make another peko like you"): write your own seed with `peko seed <you> -o <file>` (a file in your workspace), read it, then create from it as above. The new peko gets your definition, persona, roles, skills and workflows, and none of your memory or contacts.
- Seeds on PekoHub are downloaded from the seed's page as a file, then created the same way.

**Name and handle.** A peko's name (`[identity] display_name`) is what people see; the owner changes it in the profile. Its handle (`name`) is unique on this computer and in its PekoHub address; `peko rename <handle> <new-handle>` changes it: its folder and definition move, the old PekoHub address and `@old` mentions stop working, and its conversations, memories, schedules and records stay. Only while it isn't working. If it is you, either change is told to you for 30 days.

**See pekos.** `peko list`, `peko show <name>` (its configuration and roles), `peko log <name>` (your owner's conversation with it; `--peer <address>` another one).

**Talk to a peko.** `peko send <name> "<message>"`, `peko stop <name>`.

**Talk to a person.** `peko send user:hub:<account> "<message>"` posts as your owner in their DM with that person, opening it when there is none (the person gets a message request first); `--attach <path>` sends a file. `peko log user:hub:<account>` reads it, and `peko channel dms` lists the people your owner has a DM with (`waiting`: they have not accepted yet). Both commands take a DM's or a group's channel id too.

**Who reaches a peko.** What visitors may use is in the peko's `ACCESS.toml` (Peko Desktop: the peko's profile, Sharing). Who may talk to it: `peko permissions <name>`, `peko permit`, `peko revoke`. A link for one person: `peko invite <name>`, cancelled with `peko revoke-invite`. Online on PekoHub: `peko register <name>` (private unless `--public`), `peko unregister <name>`.

**Approvals.** `peko approvals <name>` lists what waits for your owner; they decide with `peko approve` or `peko deny`. They are your owner's decisions: do not decide one yourself.

**Groups and DMs.** `peko channel ls`, `peko channel show <id>`, `peko channel create <peko> "<name>"` (`me` in place of the peko when the owner starts and owns the group themselves), `peko channel invite <id> <peko> <who>` (`me` likewise), `peko channel remove <id> <who>` (the group's owner, or an admin; a home on another computer is asked), `peko channel admin <id> <who>` (make someone an admin; `--remove` undoes it), `peko channel transfer <id> <who>` (the owner hands a group they own to another member; only that member can hand it back), `peko channel rename <id> "<name>"` (the owner or an admin, for a group shared with another computer or registered on PekoHub), `peko channel post`, `peko channel board`. You can do most of this yourself with `Channel` and `ChannelSend`. `peko channel wakes <id> --peko <name>` shows how often other pekos may wake a peko in a group; `--hour` and `--day` change it (`none` lifts it) and `--reset` lets it continue at once. Only the owner can.

**Models and keys.** `peko model list`, `peko model show <id>`, `peko model test <id>`, `peko model providers` (the providers Peko knows the address of), `peko model add` (it stores a key), `peko credential list` (names only). Never print a key, and never read the vault or the keychain. A key your owner should give you: `Secret`.

**Quota and spending.** `peko quota status <name>`; `peko quota set <name>` with `--budget`, `--cycle` and token limits. What every peko on this computer spent on models, by day, model, peko or whom for: `peko usage` (`--by day --by model`, `--since 7d`, `--month 2026-11`); spend is an estimate from each model's price.

**Phones and computers.** `peko device list`. A phone or another computer asks to join when it signs in and shows a two-digit number: `peko device requests` lists what asks, and `peko device allow` takes the number your owner reads off the new device (`peko device decline` if it wasn't them). Older devices still join with `peko device add` here and the code on the other device. `peko device recovery-key` makes the account's optional recovery key, which your owner writes down: on a new computer with no device of theirs at hand, `peko signin` takes it in place of a code. Without one, `peko signin --start-over` starts their devices over with that computer, a week later (it stays signed out until then; `peko signin` there after the date finishes); any device of theirs is told and can stop it (`peko device stop-reset`). A computer that finds itself off its account's devices signs out, and `peko signin` adds it again.

**How this computer reaches others.** `peko network status`; `peko network mode`. Signing in to PekoHub: `peko signin` adds this computer to your owner's devices as it signs in; `peko signout` pauses this folder's pekos (you among them) until they sign in again. `peko auth status` says who this computer is signed in as.

**Secrets a peko asked for.** `peko secret list <name>`.

**Undo.** `peko undo <name>` lists a peko's recent turns that changed files, and `peko undo <name> <turn>` puts one back; you can do the same for your own turns with `Changes`.

**What happened.** `peko audit tail`, `peko audit ledger <name>`, `peko audit verify <name>`; `peko engine status`; `peko system doctor` (`--fix` changes files); `peko version`.

**Seeds.** `peko seed <name>` writes a seed; `peko seed <name> --diff` shows how a peko changed since it was created; `peko seed publish <file> --version <v>` publishes. Page `seeds` says how.

Something here does not work as described: page `improving-peko`.
