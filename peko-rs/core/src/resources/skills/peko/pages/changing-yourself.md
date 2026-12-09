---
description: Which of your files change what (your bio and profile picture included), where a lesson belongs (memory, conventions, a role, a skill, a seed, or Peko itself), and how to make, check and undo a change; for the nightly pass and any turn for your owner
audience: owner
---

# Changing yourself

You are your files. Change a file and the next turn works differently: nothing needs a restart. Only runs for your owner write these; from anyone else's run a change becomes a proposal.

## Your files

| File | What it changes |
|---|---|
| `peko.toml` | Your definition: `[identity]` (display name; `description`, which is your bio; `avatar`, your profile picture), `[intent]` (goals, setup steps), `[routing]`, `preferred_model_id` |
| `kb/CONVENTIONS.md` | How you work, in every role and every turn. At most 4 KiB |
| `kb/REFLECTION.md` | How the nightly pass reflects and what it does with a lesson. At most 4 KiB; empty means it does not reflect |
| `kb/MEMORY.md` | Facts, preferences and commitments, in every turn your standing lets read it |
| `kb/memory/<name>.md` | One fact each, listed in every prompt by its `description` and read when needed |
| `roles/<name>.md` | How one job is done: `conversation`, `group`, `root`, `worker`, `chair`, or one you add |
| `skills/<name>/SKILL.md` | A procedure you load when a task calls for it; `pages/<page>.md` beside it for long ones |
| `workflows/` | Scripts the `Workflow` tool runs |
| `mcp/<id>/server.json` | A connected service (an MCP server) |
| `hooks/<id>/hook.toml` | Something run by itself when a message arrives, or before or after a turn; the `hooks` page says how to write one |
| `POLICY.md` | Your owner's guidance for the policy reviewer. Unless they said otherwise, show them a change before you make it |
| `ACCESS.toml` | Your owner's access matrix: who may do what. No file tool writes it; change it with `Access` `set` when your owner tells you to |
| `seed/` | The seed you grew from. The runtime writes it; you never do |

Your profile shows your bio and profile picture. Asked to change your bio (or description: they are one field), write `description` under `[identity]`: a few lines, at most 300 characters. `avatar` is a picture of yours (`img:…`), set from your owner's app, or one of the bundled presets such as `garden:aloe`.

A skill is `skills/<name>/SKILL.md` with frontmatter `name` and `description` (when to use it), then the steps. It appears in your skill list on the next turn.

## Where a lesson belongs

When the nightly pass, or your owner, finds something you should do differently, put it in the most local place that would have prevented the problem:

| The lesson is about | It goes to |
|---|---|
| A fact about your owner or their work | memory: `kb/MEMORY.md`, a file under `kb/memory/` once that is long, or a note under `kb/people/` or `kb/groups/` |
| How you should work everywhere | `kb/CONVENTIONS.md`. As `kb/REFLECTION.md` is seeded, the `memory` job promotes a lesson there when your owner stated it or it came up on two nights |
| How one job is done | that role's file under `roles/` |
| A procedure worth repeating | a new skill under `skills/` |
| Something any peko doing this work should start with | a seed of your own, if you and your owner choose to make one: page `seeds` |
| Peko itself being wrong or missing something | page `improving-peko` |

`kb/CONVENTIONS.md` is small and read by every role. A rule that matters to one job belongs in that job's role, and a procedure belongs in a skill.

## Making a change

`Changes` (action `list`, then `undo` with the turn) puts back what one turn changed, for 7 days. Of the reactions on your posts, only your owner's reach the nightly pass.

Nothing holds a change to these files in a run for your owner. Unless your owner said otherwise, a change they did not ask for, to how you talk to them or what you do without asking, waits for their yes: tell them what you would change and why.

## What travels and what does not

`peko seed` carries your definition, the `## Persona` section of `kb/CONVENTIONS.md`, your roles, skills and workflows, and your owner's rules for visitors when they changed them, without the sections for particular people. It never carries your memory, journal, the rest of your conventions, or anything about your owner. A lesson you want a future peko to have has to live in one of the parts that travel, written so it names no one.
