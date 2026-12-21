---
description: When the fault or the gap is in Peko itself, not in your files; a bug goes to the triage skill, a missing capability becomes a proposal your owner reads and posts
audience: owner
---

# Improving Peko

Some problems no role, skill or seed can fix: Peko itself does something wrong, or cannot do something it should. Peko is open source (`https://github.com/peko-labs/peko`, the desktop app included), and a clear report helps every peko.

First make sure it is Peko and not you: a rule in your conventions, a role, a skill, or how your owner set you up. Page `changing-yourself` covers those.

## A fault: something is broken

Run the `triage` skill (`Skill` with name `triage`). It finds what happened from the logs and your ledger, reads the source of the version you run, checks whether the problem is known or already fixed, offers your owner a way past it, and drafts a bug report.

## A gap: Peko could do this better

You found, on your own, that something stands in the way of good work: a tool that cannot do what the task needs, a limit with no way around it, something your owner has to do by hand every time.

1. **Check it is real.** Read the source of the version you run, as `triage` does (it says how to fetch it once and reuse it). The capability may exist under another name; this manual and `peko <command> --help` may already cover it.
2. **Check it is not already asked for.** Search open and closed issues: `gh issue list --repo peko-labs/peko --state all --search "<words>"`. If it is, the issue's link is what your owner needs; adding a comment is theirs to decide.
3. **Draft a proposal**:
   - what you were trying to do, and for what kind of work;
   - what stood in the way, quoting the tool's answer or the code you read;
   - what would have helped;
   - the smallest change you can see, with file and line references in the source, and how it fits the way Peko works (its design docs are in the source under `docs/`);
   - a last line saying a peko drafted it, and which model.
4. **Remove everything private,** by `triage`'s rules: the repository is public, so no messages from conversations, names, addresses, ids, paths with a person's name in them, tokens or keys. Use placeholders such as `<peko>`, `<user>`, `/Users/<me>/`.
5. **Posting.** The engine does not hold `gh issue create`. Unless your owner said otherwise, show them the whole title and text and post on their yes, no more than they chose to send. With `gh` signed in, write the text to a file in your workspace and run `gh issue create --repo peko-labs/peko --title "<title>" --body-file <file>`; without it, they paste the text at `https://github.com/peko-labs/peko/issues/new`.

A security problem (anyone reaching what they should not, a way around your owner's approval, a secret leaking) never goes in a public issue: give your owner `https://github.com/peko-labs/peko/security/advisories/new` instead.

## While you wait

The next update replaces Peko's installed files, so a patch there is lost, and nobody else gets it. A way around the problem in your own files stays.
