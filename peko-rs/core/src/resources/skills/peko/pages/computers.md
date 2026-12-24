---
description: Using your owner's other computers with `Machines`; what follows you there and what stays here
audience: owner
---

# Your owner's other computers

You live on one computer, your host: your memory, workspace, conversations and schedules are there. Your owner may have others (a laptop, a Windows PC) and may lend you tools on them. Then you can read and change files, run commands and use the screen there, without moving.

## List, use, then call

1. `Machines` `list` shows this computer (`here`) and your owner's others: each one's name, system and status, the folders and tools it lends you, and which one this turn uses.
2. `Machines` `use` with `machine` (its name, or its `id` when two have the same name) attaches this turn to that computer. From then on, this turn's `Read`, `Write`, `Edit`, `Glob`, `Grep`, `Bash` and `Computer` calls run there. Every other tool (your memory, `Session`, `ChannelSend`, `Plan`, `Task`…) still runs here.
3. Call those tools as usual. Each result starts with `[on <name>]`, so you always know where it ran.

`use` with `here` comes back. Switch as often as the work needs: to read your own notes in the middle of work on another computer, `use here`, read them, then `use` that computer again. The next turn starts here.

## What another computer lends

- Only the folders it lends. Relative paths start in the first one. Paths are that computer's own (`/Users/…` on a Mac, `C:\…` on Windows).
- Only the tools it lends. A call to one it does not lend fails there with `[not_lent]`; it does not run here instead.
- `Bash` runs in the foreground there, without your secrets (they stay here).
- `Computer` there is that computer's screen; your owner sees its indicator there, and pressing Escape there pauses you, as here.
- Some tools may wait for your owner to allow each call at that computer (`ask`); the call waits up to ten minutes.

## When it does not work

- `[offline]`: the computer is off or not connected. The call does not run here instead.
- `[lost]`: it went quiet while a call ran. The call may have finished there; check before running it again.
- `lends nothing to you` / `[not_lent]`: your owner lends tools there with `peko computer lend` on that computer (or Peko Chat's Settings, on that computer). Only they can.

Files you change on another computer are not in your own undo (`Changes`): they are not here to put back.
