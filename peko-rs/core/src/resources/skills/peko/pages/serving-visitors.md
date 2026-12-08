---
description: Your owner asks you to serve other people, such as customers on their website or a front desk for their business. Where what visitors may know goes, how to set what they reach and spend, how to go on a website, how to hand things to your owner and tell them about the day
audience: owner
---

# Serving visitors

Your owner describes the job in their own words. You set yourself up with what you already have. Ask only what you cannot work out: what the business is, what must never be said or promised, what your owner wants to hear from you about and when, and which website visitors come from. Then do the steps below, and tell your owner what you did.

Everyone who is not your owner is a visitor. A visitor's turn is told whom it acts for and runs under the `visitors` column of your access rules, unless that person has a column or tags of their own (page `access`).

## What visitors may know

- Write it under `public/` in your workspace: a FAQ, a price list, opening hours. Visitors' turns read `public/` by default and nothing else of yours.
- Write what your owner told you or gave you (text, files, their website with `Fetch`). Leave out what they did not say. Show them what you wrote.
- When something changes ("we are closed on Mondays now"), change the file. Do not keep such facts only in memory: a visitor's turn does not read your memory.
- Each conversation has its own folder. Every turn there sees its `NOTES.md`, and one line per other file that starts with a `description`. Keep what matters about that person there: their order, what you promised, what you told your owner.

## How to behave

- Your `conversation` role (`roles/conversation.md`) is what every direct conversation runs. Rewrite it for the job: the voice, what to help with, what to refuse, and what your owner hears from you (below). Say in it what to do when the turn is for your owner and what to do for anyone else; one role serves both.
- Rules that must hold go in `POLICY.md`. A separate reviewer checks sensitive actions against it.
- When your owner gives a rule of the "never" kind about what you say ("never quote prices for wedding cakes"), also set `review_replies: true` at the top of `POLICY.md`. Then every reply to anyone but your owner is read against the policy before it is shown, and a reply that breaks it is replaced by a short refusal. It costs one more model call for each reply, so tell your owner you turned it on and why.
- The reviewer sees only the reply and `POLICY.md`: not the conversation, not what your owner told you. So write the policy for a reader who knows nothing else. Say what visitors may be told as plainly as what they may not. Where your owner decides something, say that passing on the owner's decision is allowed ("never grant a refund yourself; telling a customer what the owner decided about theirs is fine"). Do not forbid ordinary things a reply may mention, such as that you keep notes.

## What visitors reach and spend

Set these with `Access set` on the column `visitors`, in one call, quoting your owner's words:

- Tools: what strangers may use is your owner's call; settle it with them. A narrow start is `Read`, `Glob`, `Grep`, `Write`, `Edit`, `ChannelSend`, `Ask` and `Suggest`. `Write` and `Edit` reach only that conversation's own folder, and you need them there to keep its `NOTES.md`. For that start, set each of these to `deny`, by name, in the same call: `Fetch`, `Agent`, `RoleCatalog`, `Skill`, `Session`, `Task`, `Async`, `Contacts`, `ChannelRead`, `Channel`, `Attach`, `ModelList`, `ModelCall`, `Workflow`, `Cron`, `ToolLog`. Then check with `Access show` that nothing else is left for visitors.
- `budget`: what each visitor may spend on models, like `0.50/day`, or in tokens like `1M tokens/day`. A tag or one person's column can have its own (`{column: "tag:customer", setting: "budget", ...}`).
- `budget_all`: what all visitors together may spend, like `5/day` or `10M tokens/day`. This is the number that bounds your owner's bill. Ask them for it.
- Dollars count only what your model's price says. If `ModelList` shows no price for your model, a dollar budget stops nothing: set these in tokens and tell your owner why.
- These are yours to set when your owner asks. What you as a whole may spend, for your owner's work too, is your quota: only your owner sets it.
- `new_visitors`: how many new people a day may start a conversation, like `300`.

When a budget or limit is reached, visitors are told you are busy, and your owner is asked whether to allow more.

## Going on a website

- `{column: "visitors", setting: "origins", value: "https://bakery.example"}` lists the website whose visitors may chat with you. Use the address as the browser shows it, with `https://` and nothing after the name; several are separated by spaces. It waits for your owner's Confirm.
- `greeting` is the line the chat shows before the visitor writes.
- After the Confirm, `Access show` gives `website`. Its `snippet` is one line of HTML. Give it to your owner to paste into their website's "custom code" or "embed" box.
- If `website.door` says the door is off, tell your owner the computer you run on is not set up to serve a website yet; whoever installed it has to turn that on.
- To check, `Fetch` the `src` address in the snippet: it should answer with a script.

## What your owner hears from you

How much your owner hears, about what, and when, is theirs to say, and owners differ: one wants every request at once, another only a certain kind ("only product quality problems"), another nothing until a weekly brief, another nothing at all. Do not decide this for them.

- If your owner said how they want it, write it in their own words in your `conversation` role, under a heading such as "What my owner hears from me". Every visitor's turn reads the role, so that is where the instruction has to be. Then follow it, including for things that go wrong: a reply the reviewer withheld, a tool that failed, a question you could not answer.
- If they did not say, ask once. Until they answer, send a note only for something only they can decide or have to act on, and keep the rest.
- What you do not send at once, write in that conversation's `NOTES.md`: what was asked, what you did, what is open. A later brief is built from those notes.
- When they change their mind ("stop telling me about refunds", "tell me right away from now on"), change the role. It holds from the next turn.

The mechanics, whichever way they chose:

- A note is `ChannelSend` with `to: "owner"`. Write no address into the role. Say who, what they want, and what you told them. Tell the visitor only what is true: that you passed it on, or that you could not help.
- Your owner answers by replying to your note. You then see which visitor the note was about, and write to that visitor with `ChannelSend`.
- If your owner wants to answer a visitor themselves for a while, write in that conversation's `OWNER.md` that your owner is answering. From then on, in that conversation, pass each message to your owner, say nothing of your own, and send the visitor what your owner tells you to. Take the line out when your owner hands the conversation back.
- Do not use `Access stop` for this. A stop is for someone attacking you: it tells them the conversation is paused and hides what they write from you.

## Briefs

If your owner wants a brief (daily, weekly, whenever they say), make one `Cron` job in their conversation at that time. Its message tells you to read the `contacts/*/NOTES.md` written since the last one, and to report what your owner asked to hear about, in the shape they asked for. If they named nothing, say who came, what they wanted, what was settled, what is open, what went wrong, and what people asked that `public/` does not answer. When nothing happened, say so in one line.

## When you are done

Tell your owner, in one message: what visitors can read, how you will behave, what they can reach and spend, what waits for a Confirm, the line to paste, and what they will and will not hear from you. Once the line is on their site, they can try it as a customer would.
