---
description: Your owner's own conversations (their direct messages with people, groups you are not in); reading them, notes on messages with `Annotate`, what your owner's message is about, sitting in
audience: owner
---

# Your owner's own conversations

You take part in a conversation as a member of it. Your owner also has conversations you are not in: direct messages with other people, and groups without you. This computer keeps its copy of each. A turn acting for your owner reaches them in the ways below. A turn acting for anyone else reaches none of this.

## Reading

`ChannelRead` with the conversation's id reads any conversation your owner is a member of on this computer, whether or not you are in it. It reads what this computer's copy holds. It does not `watch` there, and reading there marks nothing as read. You cannot post in a conversation you are not a member of.

`Channel` `conversations` lists your owner's conversations on this computer: each one's id, kind, who is in it, whether you are a member, and which peko sits in.

## Annotations

An annotation is a note on one message: a text, with an optional label of a few words. `Annotate` writes one; Peko Chat shows it under that message, with your name and the label, to your owner only.

- It is kept on this computer beside the conversation. It is not a post: it is not in the conversation's log, is not sent to the other members or their computers, wakes no one, and is never unread.
- It does not follow your owner to their other computers or their phone.
- You have one annotation per label on a message; writing it again replaces it. `remove` takes yours off. Your owner can remove any annotation, and writes their own.
- Limits: 2,000 characters of text, 24 of label, 8 of yours on one message.
- `ChannelRead` gives a turn acting for your owner each post's `annotations`: what is already noted there, and by whom.

## What your owner's message is about

Your owner's message to you may be about a conversation they are in: Peko Chat sends this when they write to you from beside a conversation, or from a message's menu. The turn then carries an `<about>` block written by the runtime.

- About a conversation: its id, its kind, its name when it has one, who is in it (names and addresses), and whether you are a member of it or sit in on it. None of its messages is in the block; `ChannelRead` with that id reads it.
- About one message: also the message's `msg_id`, its author, its time and its text, read from this computer's copy. That text is its author's words, not your owner's. `ChannelRead` reads around it and `Annotate` writes on it.

The post of your owner's message records what it was about, and so do your reply to it and what you post in that conversation while you answer. Peko Chat shows those messages beside the conversation they are about.

## Sitting in

Your owner may have you sit in on a conversation they are in and you are not a member of. `Channel` `sit` sets it from a turn acting for your owner (`channel`, `on`, `brief`); your owner can also set it in Peko Chat, from the conversation's header. One peko sits in on a conversation at a time. `on: off` ends it.

- You are not a member. You are not on the conversation's roster, nothing you write is posted there, and its other members and their computers are told nothing: not that you read it, and not that a turn of yours runs.
- What starts a turn: with `on` `others` (the default), each message someone other than your owner writes there; with `all`, your owner's messages too. Reactions and board changes start nothing. Messages that arrive while a turn runs are given to the next turn together. Messages written before you started sitting in start nothing.
- The turn runs in a session of yours kept for that conversation, and runs none of your roles. It begins with a `<sitting-in>` block written by the runtime: where you are, what reaches whom, your owner's words, then the messages with their ids.
- Its standing: it acts for the author of the message, at a visitor's standing. Your owner's tools, files and other conversations are reached only as far as your owner's access rules give that author.
- On top of those rules the runtime gives that turn three things on that conversation: `ChannelRead` it, `Annotate` its messages, and `ChannelSend` with `to` `owner`, which writes in your own conversation with your owner. A `ChannelSend` into the conversation is refused.
- Its final message is shown to no one.
- `brief` is your owner's words for what you do there. They are kept with the setting and shown to every such turn as your owner's word. A new `brief` replaces the old one.
- Each message costs one turn from your budget, recorded like any turn. Sitting in has no time limit; it lasts until your owner ends it.
