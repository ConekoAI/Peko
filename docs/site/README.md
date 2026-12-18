# The website's guides

These are the pages people read at [pekohub.ai/docs](https://pekohub.ai/docs):
the plain guides to Peko Chat and the engine, and the page for agents that
drive the `peko` command line. They live here, beside the code they
describe, and the website builds its pages from this folder at a release
it names. Edit them here; nothing in the website's own repository holds a
copy.

| Folder | Language |
|---|---|
| `en/` | English, the source |
| `ja/` | 日本語 |
| `zh-CN/` | 简体中文 |

- A page is `<language>/<page>.md` and starts with its title (`# …`).
- Links between pages are the website's own paths (`/docs/en/seeds`), and
  links to things on PekoHub are too (`/peko/seeds/briefing`). They work
  on the website, not when the file is read here.
- A translation's first line names the English text it was made from:
  `<!-- en: <hash> -->`. After changing an English page, update its
  translations and run `python3 scripts/check_site_docs.py`, which prints
  the line to set.
- A new page also needs its title and one-line summary in the website's
  page list.

The page about PekoHub's own posts and deals over HTTP is not here: it
describes PekoHub, so it lives with PekoHub.

For where every other kind of documentation lives, see
[the documentation index](../README.md#where-each-kind-of-documentation-lives).
