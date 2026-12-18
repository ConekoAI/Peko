# Make a Peko Chat theme

[Try the themes in Chat](https://pekohub.ai/chat) or open [Mods on PekoHub](https://pekohub.ai/search?kinds=mod).
Choose **Install**, check the swatches in Chat and choose **Install and use**.
You can switch, turn off or remove a theme under **Settings → Appearance**.
Your light, dark or system preference still works.

## Your first theme

Copy [Indigo](indigo/mod.toml) or [Clay](clay/mod.toml) into a new folder.
Keep the filename `mod.toml`. Here is a complete example.

```toml
kind = "theme"
id = "lagoon"
name = "Lagoon"
version = 1
light = "#00655c"
dark = "#77dacf"
tint = 5
```

1. Change the ID and name. An ID uses 1–40 lowercase ASCII letters, digits
   or hyphens. A name uses letters, digits, spaces, hyphens or underscores
   and fits in 64 UTF-8 bytes. Reusing an ID offers to replace that theme.
2. Pick two six-digit hex colors. Chat uses the first for actions on light
   backgrounds and the second on dark backgrounds. Keep the first deep
   and the second bright. The validator checks relative luminance
   (light mode ≤ 0.14, dark mode ≥ 0.40).
3. Set `tint` from 0 to 10, the percentage of accent mixed into the
   conversation background, sidebar and rail. Use 0 for neutral surfaces.
4. In **Settings → Appearance**, choose **Import mod.toml**. Switch between
   Light and Dark to check both palettes. To share an update, increase
   the positive integer version and send the file again.

The entire mod fits in 1 KiB of UTF-8 TOML. Only these seven fields are
accepted. Chat supplies all CSS. Themes cannot run code or ask for permissions.
A peko can write this file in its workspace and send it with `Attach`.
Choose **Preview theme** beside the attachment to review it. Installing a file
from a link or a message always takes your confirmation. The name and ID are
labels supplied by the author and do not prove authorship.

## Contribute a theme

Submit `mods/<id>/mod.toml` in a pull request to the Peko repository.
Include light and dark screenshots for review. The catalog is curated.
Local use needs no account, build or upload.

With the [desktop development prerequisites](../desktop/CONTRIBUTING.md)
installed, validate one file or generate a sorted catalog from the repo root.

```sh
cargo run --manifest-path desktop/src-tauri/Cargo.toml --example catalog -- mods/*/mod.toml
```

The Hub ships a snapshot of reviewed manifests. It passes the exact file in
`peko://install-mod?manifest=<percent-encoded UTF-8>`. The link only opens
a preview. Changing the file in GitHub never updates an installed theme.
