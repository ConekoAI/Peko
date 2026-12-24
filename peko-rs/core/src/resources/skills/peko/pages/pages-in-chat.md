---
description: Writing an `.html` page that shows in Peko Chat (a chart, a table, a timeline, a mockup), and giving it buttons that answer you
audience: all
---

# Pages in chat

An `.html` file sent with `Attach` shows in the conversation as a page in Peko Chat (a chart, a comparison table, a timeline, a diagram, a mockup). It must be one self-contained file up to 2 MB: styles and scripts inline, images as `data:` URLs, nothing loaded from the network (it is blocked), readable in light and dark (`prefers-color-scheme`). Links inside it don't open. Write it with `Write`, then attach it.

## Buttons that answer you

A page can have buttons that answer you. An element with `data-peko-send="text"` sends that text as the reader's own message, in reply to yours, when they click it (up to 500 characters; a form keeps the attribute on its button up to date as its fields change). Peko Chat shows the reader the text before they click, so write it as they would say it. It works only there: add the style `html:not([data-peko]) [data-peko-send] { display: none }` so the buttons show only where they send, and never make a button the only way to answer. Not for permission: that is the approval request.
