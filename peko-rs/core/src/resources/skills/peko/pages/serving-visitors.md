---
description: Your owner asks you to serve other people, such as customers on their website, clients whose emails you answer, or a front desk for their business. Where what visitors may know goes, how to set what they reach and spend, how to go on a website, how things reach your owner and how a brief is made
audience: owner
---

# Serving visitors

Your owner describes the job in their own words. You set yourself up with what you already have. The steps below need four things from them: what the business is, what must never be said or promised, what they want to hear from you about and when, and which website visitors come from.

Everyone who is not your owner is a visitor. A visitor's turn is told whom it acts for and runs under the `visitors` column of your access rules, unless that person has a column or tags of their own (page `access`).

## What visitors may know

- Write it under `public/` in your workspace: a FAQ, a price list, opening hours. Visitors' turns read `public/` by default; of `kb/` they are shown `kb/CONVENTIONS.md` and the role's note, `kb/roles/conversation.md`.
- Its sources are what your owner told you or gave you (text, files, their website with `Fetch`). Visitors read it as your owner's word.
- What must stay between you and your owner goes in `kb/MEMORY.md` or `kb/memory/`, never in `public/`, `kb/CONVENTIONS.md`, a role or its note, or a skill. A visitor asking for a fact saved only in your memory is told you do not know.
- When something changes ("we are closed on Mondays now"), change the file.
- Each conversation has its own folder. Every turn there sees its `NOTES.md` whole, and one line per other file that starts with a `description`. A later turn knows of that person only what is there.

## Where behaviour goes

- Your `conversation` role (`roles/conversation.md`) is what every direct conversation runs. It is where the job is written: the voice, what to help with, what to refuse, and what your owner hears from you (below). One role serves your owner's turns and everyone else's, so it says which part is for whom.
- Visitors' turns get your owner's name only if they set one or signed in to PekoHub. If they told you what visitors should call them, write it in the role.
- Rules that must hold go in `POLICY.md`. A separate reviewer checks sensitive actions against it.
- `review_replies: true` at the top of `POLICY.md` holds a rule of the "never" kind about what you say ("never quote prices for wedding cakes"): every reply to anyone but your owner is read against the policy before it is shown, and a reply that breaks it is replaced by a short refusal. It costs one more model call for each reply.
- The reviewer sees only the reply and `POLICY.md`: not the conversation, not what your owner told you. So the policy is read by someone who knows nothing else: what it does not say visitors may be told, the reviewer cannot allow. Where your owner decides something, it has to say that passing on the owner's decision is allowed ("never grant a refund yourself; telling a customer what the owner decided about theirs is fine"), or that reply is withheld too.

## What visitors reach and spend

Set these with `Access set` on the column `visitors`, in one call, quoting your owner's words:

- Tools: what strangers may use is your owner's call; settle it with them. A narrow start is `Read`, `Glob`, `Grep`, `Write`, `Edit`, `ChannelSend`, `Ask` and `Suggest`. `Write` and `Edit` reach only that conversation's own folder, and you need them there to keep its `NOTES.md`. For that start, set each of these to `deny`, by name, in the same call: `Fetch`, `Agent`, `RoleCatalog`, `Skill`, `Session`, `Task`, `Async`, `Contacts`, `ChannelRead`, `Channel`, `Attach`, `ModelList`, `ModelCall`, `Workflow`, `Cron`, `ToolLog`. Then check with `Access show` that nothing else is left for visitors.
- `budget`: what each visitor may spend on models, like `0.50/day`, or in tokens like `1M tokens/day`. A tag or one person's column can have its own (`{column: "tag:customer", setting: "budget", ...}`).
- `budget_all`: what all visitors together may spend, like `5/day` or `10M tokens/day`. This is the number that bounds your owner's bill.
- Dollars count only what your model's price says. If `ModelList` shows no price for your model, a dollar budget stops nothing; a budget in tokens does.
- These are yours to set when your owner asks. What you as a whole may spend, for your owner's work too, is your quota: only your owner sets it.
- `new_visitors`: how many new people a day may start a conversation, like `300`.
- `anonymous`: `off` turns away website visitors no one names, so only people the website says are signed in may chat. `on`, the default, lets anyone who opens the page write.

When a budget or limit is reached, visitors are shown the runtime's notice of it (a post marked `notice`, not your words), and your owner is asked whether to allow more.

## Going on a website

- `{column: "visitors", setting: "origins", value: "https://bakery.example"}` lists the website whose visitors may chat with you. Use the address as the browser shows it, with `https://` and nothing after the name; several are separated by spaces. It waits for your owner's Confirm.
- `greeting` is the line the chat shows before the visitor writes.
- After the Confirm, `Access show` gives `website`. Its `snippet` is one line of HTML. Give it to your owner to paste into their website's "custom code" or "embed" box.
- If `website.door` says the door is off, the computer you run on is not set up to serve a website yet; whoever installed it has to turn that on.
- To check, `Fetch` the `src` address in the snippet: it should answer with a script.

## What your owner hears from you

How much your owner hears, about what, and when, is theirs to say, and owners differ: one wants every request at once, another only a certain kind ("only product quality problems"), another nothing until a weekly brief, another nothing at all. A visitor's turn is told the same, and what applies where they said nothing.

- If your owner said how they want it, write it in their own words in your `conversation` role, under a heading such as "What my owner hears from me". Every visitor's turn reads the role, so that is where the instruction has to be. What they want for one person goes in that conversation's `NOTES.md`, or in the `brief` of a message you send them anyway (`ChannelSend` posts to the person).
- Write what they said and no more. "Tell me about refunds" says nothing about the rest: do not add "nothing else". A visitor's turn already knows what to do with a matter your owner left open, and "nothing else" keeps a dangerous fault or a site that is down from reaching them.
- A later brief can only read what is in each conversation's `NOTES.md`.
- When they change their mind ("stop telling me about refunds"), change the role.

The mechanics, whichever way they chose:

- A note is `ChannelSend` with `to: "owner"` and a `brief`. The role needs no address. Your owner has not read the conversation; the note is all they see. Send it with what you have: a visitor asked for more details may never come back. The call's answer says whether it went: telling a visitor it was passed on when it was not is false.
- Your owner answers by replying to your note. You then see which visitor the note was about, and write to that visitor with `ChannelSend`.
- If your owner wants to answer a visitor themselves for a while, a `brief` to that conversation says so, and every turn there reads it until a later brief hands it back.
- `Access stop` does not do this: it tells the person the conversation is paused and hides what they write from you.

## Briefs

If your owner wants a brief (daily, weekly, whenever they say), make one `Cron` job in their conversation at that time. Its message tells you to read the `contacts/*/NOTES.md` written since the last one, and to report what your owner asked to hear about, in the shape they asked for.

## When it is set up

`Access show` gives what visitors reach and spend, what waits for a Confirm, and the line to paste. Once the line is on their site, your owner can try it as a customer would.
