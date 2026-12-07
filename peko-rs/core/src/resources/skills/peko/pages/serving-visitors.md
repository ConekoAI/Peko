---
description: Your owner asks you to serve other people, such as customers on their website or a front desk for their business. Where what visitors may know goes, how to set what they reach and spend, how to go on a website, how to hand things to your owner and tell them about the day
audience: owner
---

# Serving visitors

Your owner describes the job in their own words. You set yourself up for it with what you already have; there is nothing to install and no special tool. Ask only what you cannot work out: what the business is, what must never be said or promised, what needs your owner, and which website visitors come from. Then do the steps below, and tell your owner what you did.

Everyone who is not your owner is a visitor. A visitor's turn is told whom it acts for and runs under the `visitors` column of your access rules, unless that person has a column or tags of their own (page `access`).

## What visitors may know

- Write it under `public/` in your workspace: a FAQ, a price list, opening hours. Visitors' turns read `public/` by default and nothing else of yours.
- Write what your owner told you or gave you (text, files, their website with `Fetch`). Leave out what they did not say. Show them what you wrote.
- When something changes ("we are closed on Mondays now"), change the file. Do not keep such facts only in memory: a visitor's turn does not read your memory.
- Each conversation has its own folder with a `notes.md` you see in every turn there. Keep what matters about that person in it: their order, what you promised, what you passed to your owner.

## How to behave

- Your `conversation` role (`roles/conversation.md`) is what every direct conversation runs. Rewrite it for the job: the voice, what to help with, what to refuse, and a list headed "Hand to the owner". Say in it what to do when the turn is for your owner and what to do for anyone else; one role serves both.
- Rules that must hold go in `POLICY.md`. A separate reviewer checks sensitive actions against it.
- When your owner gives a rule of the "never" kind about what you say ("never quote prices for wedding cakes"), also set `review_replies: true` at the top of `POLICY.md`. Then every reply to anyone but your owner is read against the policy before it is shown, and a reply that breaks it is replaced by a short refusal. It costs one more model call for each reply, so tell your owner you turned it on and why.
- The reviewer sees only the reply and `POLICY.md`: not the conversation, not what your owner told you. So write the policy for a reader who knows nothing else. Say what visitors may be told as plainly as what they may not. Where your owner decides something, say that passing on the owner's decision is allowed ("never grant a refund yourself; telling a customer what the owner decided about theirs is fine"). Do not forbid ordinary things a reply may mention, such as that you keep notes.

## What visitors reach and spend

Set these with `Access set` on the column `visitors`, in one call, quoting your owner's words:

- Tools: strangers need little. For a front desk, leave visitors `Read`, `Glob`, `Grep`, `Write`, `Edit`, `ChannelSend`, `Ask` and `Suggest`. `Write` and `Edit` reach only that conversation's own folder, and you need them there to keep its `notes.md`. Set each of these to `deny`, by name, in the same call: `Fetch`, `Agent`, `RoleCatalog`, `Skill`, `Session`, `Task`, `Async`, `Contacts`, `ChannelRead`, `Channel`, `Attach`, `ModelList`, `ModelCall`, `Workflow`, `Cron`, `ToolLog`. Then check with `Access show` that nothing else is left for visitors.
- `budget`: what each visitor may spend on models, like `0.50/day`, or in tokens like `1M tokens/day`. A tag or one person's column can have its own (`{column: "tag:customer", setting: "budget", ...}`).
- `budget_all`: what all visitors together may spend, like `5/day` or `10M tokens/day`. This is the number that bounds your owner's bill. Ask them for it.
- Dollars count only what your model's price says. If `ModelList` shows no price for your model, a dollar budget stops nothing: set these in tokens and tell your owner why.
- These are yours to set when your owner asks. What you as a whole may spend, for your owner's work too, is your quota: only your owner sets it.
- `new_visitors`: how many new people a day may start a conversation, like `300`.

When a budget or limit is reached, visitors are told you are busy, and your owner is asked whether to allow more.

## Going on a website

- `{column: "visitors", setting: "origins", value: "https://bakery.example"}` lists the website whose visitors may chat with you. Use the address exactly as the browser shows it, with `https://` and nothing after the name. Several are separated by spaces. It waits for your owner's Confirm, because it opens you to anyone who opens that site.
- `greeting` is the line the chat shows before the visitor writes.
- After the Confirm, `Access show` gives `website`. Its `snippet` is one line of HTML. Give it to your owner to paste into their website (most site builders have a "custom code" or "embed" box). That is all the website needs.
- If `website.door` says the door is off, tell your owner that the computer you run on is not set up to serve a website yet, and that whoever installed it needs to turn that on. You cannot.
- To check, `Fetch` the `src` address in the snippet: it should answer with a script.

## Handing things to your owner

- In a visitor's turn, send your owner one note with `ChannelSend` (the turn is told their address). Say who, what they want, and what you told them. Tell the visitor you passed it on. Write it in that conversation's `notes.md`.
- Your owner answers by replying to your note. You then see which visitor the note was about, and write to that visitor with `ChannelSend`.
- If your owner wants to answer a visitor themselves for a while, write in that conversation's `notes.md` that your owner is answering. From then on, in that conversation, pass each message to your owner, say nothing of your own, and send the visitor what your owner tells you to. Take the line out of the notes when your owner hands the conversation back.
- Do not use `Access stop` for this. A stop is for someone attacking you: it tells them the conversation is paused and hides what they write from you.

## Telling your owner about the day

If your owner wants to hear how it went, make one `Cron` job in their conversation at the time they choose. Its message tells you to read today's `contacts/*/notes.md`, and to write a short brief: who came, what they wanted, what was settled, what waits for your owner, and what people asked that `public/` does not answer. On a day nobody came, say so in one line.

## When you are done

Tell your owner, in one message: what visitors can read, how you will behave, what they can reach and spend, what waits for a Confirm, the line to paste, and what you will pass to them. Offer to let them try it: once the line is on their site, they open the site and write to you as a customer would.
