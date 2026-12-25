---
description: Scheduling with `Cron`; what each kind of job costs, how runs are spaced, changing or checking a job, and the jobs the runtime keeps for you
audience: all
---

# Schedules

`Cron` keeps your scheduled jobs. Name an existing job by its `id` or `label`.

## Two kinds of job

- A `message` job delivers an instruction to you at each fire and runs a full turn: one model call or more every time. Use it for reminders and pings whose text should vary. Its `interval_ms` is at least 60000.
- A `tool` + `params` job makes that exact call at each fire, with no model call of its own. Use it when the same call does the work.

Every wake-up of a `message` job costs tokens.

To come back once to something you promised in a conversation, give its `Task` a `checkAt` instead of making a job.

## When it runs

One of: `delay` for "in N" one-shots (preferred: no clock arithmetic), `at`, `cron` (weekday 0 and 7 are Sunday, or use names), `interval_ms`, or `idle_ms`. `timezone` goes with `cron` and `at`; without it they use this machine's.

Runs of one job never overlap. An interval keeps its grid: a run that ends past its next slot runs once more at once (one catch-up, never a burst), and a failed run waits for the next slot. So keep each turn shorter than its interval.

A one-shot job deletes itself after firing; one that could not run because your model cannot be used stays until it has run. Read its runs by the `id` that `create` returned: a label finds only a live job.

## Changing and checking

- `update` changes a job in place and keeps its id; prefer it to deleting and creating again. `enabled` pauses or resumes. A job is paused after 3 failed runs in a row; `enabled: true` starts it again.
- If your model cannot be used (its key is refused or missing, or the model is not set up), your `message` jobs and your `Agent` jobs are not paused: they try about once an hour (a `cron` job only at its own times), and your owner is told once. When the owner fixes the key or picks another model they go on by themselves: a `cron` job at its next regular time, an interval job or an overdue one-shot right away. A late reminder says when it was due.
- `trigger` fires a job now, even a disabled one, to check a new job's wiring. It runs in the background and joins a run already in flight.
- `history` gives a job's runs, newest first, with output and error. `list` shows each job's next run and the last one's status.

## The runtime's own jobs

`genesis`, `keepalive`, `memory` and `round` are yours but the runtime relies on them: what it does for them holds only under those ids. Retune them with `update`; deleting or pausing one is refused except when your owner asks in a message of their own. The `memory` turn itself only reads the schedule (`list`, `history`), and so does a round.

A `round` is your look at everything else: it runs in the session `/round` after something changed (someone wrote, a run failed, a file was edited by hand), once that has settled for 10 minutes or gone on for 30, and at least 30 minutes after the last one. It opens with an `<activity>` list of who wrote, which runs ended, which files changed and what waits on your owner. It has only tools that run nothing; what needs more goes in `Plan`, for the main session. Nothing changed, no round.
