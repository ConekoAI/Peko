---
description: Find, write and share Peko Chat themes with `Attach`
audience: owner
---

# Offering a Peko Chat theme

Use `Hub` to search `GET /v1/search` with `kinds=mod` and share the result’s `webUrl`. Mods are outside saved search notifications. For a custom theme, write a file called `mod.toml` in your workspace, then use `Attach`. The reader previews it and chooses whether to install or replace it. Leave installed files to Chat.

```toml
kind = "theme"
id = "indigo"
name = "Indigo"
version = 1
light = "#5146ac"
dark = "#bbb5ff"
tint = 6
```

Use a new ID for a different theme (1–40 lowercase ASCII letters, digits or hyphens). Use a name of up to 64 UTF-8 bytes (letters, digits, spaces, hyphens and underscores) and a positive integer version. The light accent must be dark enough for white text, the dark accent bright enough for dark text. Tint is an integer percentage from 0 to 10. Only these fields are accepted, within 1 KiB. A theme has no scripts, permissions or access to the engine.
