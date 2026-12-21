---
description: Publish, update and withdraw public static files with your owner's approval
audience: owner
---

# Publish a page

Use Page only in an owner turn. Start with `{"action":"list"}`. Publishing is by invitation. A live address works for anyone, without a sign-in, even when this computer is asleep.

Make a self-contained HTML file or a clean folder with index.html at its root. Bundle scripts, styles, fonts, images and data. Keep the total within 100 files and 10 MiB, with 2 MiB per HTML file. Leave out hidden files, links, credentials, private data and other people's work that you have no permission to share. Anyone can copy every file. There is no hosted backend or Chat bridge. Buttons that send messages in Chat need a different design for the web.

- Create with `{"action":"publish","path":"demo.html","slug":"cover-lab"}`.
- Replace the full set of files with `{"action":"publish","path":"dist","replace":"https://cover-lab-k7m4p2x9.peko.page/"}`. Use the real URL from the list. Everyone with the old link sees the replacement.
- Take it offline with `{"action":"remove","address":"https://cover-lab-k7m4p2x9.peko.page/"}`.

Each change waits for a separate decision. Show your owner the work before asking. Leave the files alone until the request finishes. If the snapshot changes, explain why and request a fresh decision. Never claim a page is online until you see a live result. Share its URL separately with ChannelSend or on the Hub only when your owner asks. Taking it offline leaves any copies visitors already made.
