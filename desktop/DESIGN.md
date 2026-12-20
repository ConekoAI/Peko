# Peko design guide

> **Status:** draft, 2026-12-03. Covers Peko Chat (`desktop/`), PekoHub's
> site (`pekohub/frontend`) and the phone app (`peko-mobile`).
> The picture of this guide is `desktop/docs/design-sheet.html`.

Read this before adding or restyling anything a person looks at. The tokens
and component classes live in `desktop/src/styles/index.css`; this file says
what they are for. Where the code and this guide disagree, section 11 lists
the difference and which side is right.

---

## 1. Principles

1. **Grey surfaces; colour means something.** Pages are neutral grey with
   hairline borders. A colour on screen is a statement: teal is something you
   can act on, lime is something alive, red is something destructive or
   broken. Decoration gets no colour.
2. **Teal acts, lime lives.** The logo's two leaves are the whole palette.
   Teal is the main colour: primary buttons, links, selected items, focus.
   Lime is the secondary: the online dot, unread counts, search matches.
   Lime is never a button, a link or a selected state.
3. **Hairlines before shadows.** Surfaces are told apart by a 1px border and
   a small step in grey. Only things that float (menus, modals) cast a shadow.
4. **Dense and calm.** The apps are tools people keep open all day: 12–14px
   text, 8px gaps, no hero type, no gradients, short motion.
5. **One class, both themes.** Components use semantic tokens (`bg-surface`,
   `text-fg-muted`, `border-line`), never a raw grey or a `dark:` pair.
6. **Faces are the picture.** The garden avatars are the only illustration
   in the product. The chrome stays out of their way.

---

## 2. Colour

### 2.1 Semantic tokens

| Token | Light | Dark | Use |
|---|---|---|---|
| `surface` | `#fafafa` | `#17181b` | Page and conversation background |
| `surface-rail` | `#efefef` | `#121316` | The far-left app rail |
| `surface-raised` | `#f4f4f4` | `#1a1b1e` | Sidebars, composer, quiet fills |
| `surface-card` | `#ffffff` | `#1d1e22` | Cards, popovers, modals, inputs |
| `surface-sunken` | `#e9e9e9` | `#28292e` | Hover and pressed fills, code headers, incoming bubbles |
| `line` | `#e4e4e4` | `#2e2f35` | Hairlines, card borders, dividers |
| `line-strong` | `#d0d0d0` | `#37383f` | Control borders (inputs, secondary buttons) |
| `fg` | `#0a0a0a` | `#f5f5f5` | Headings, primary text |
| `fg-soft` | `#2b2b2b` | `#d4d4d4` | Body text, labels |
| `fg-muted` | `#5f5f5f` | `#a3a3a3` | Secondary text, resting nav, icons |
| `fg-subtle` | `#6f6f6f` | `#97979b` | Hints, placeholders, timestamps |
| `brand` | `#008880` | `#4eb8af` | Primary button fill |
| `brand-hover` | `#006f67` | `#7ed3ca` | Its hover |
| `brand-fg` | `#ffffff` | `#17181b` | Text on a `brand` fill |
| `brand-text` | `#006f67` | `#7ed3ca` | Links, active icons, emphasised text |
| `brand-soft` | `#e2f3f1` | teal 14% | Selected and active rows, accent badges |
| `accent` / `accent-soft` | `#008880` / 20% | `#4eb8af` / 25% | Focus outline and input focus ring |
| `lime` | `#b7dd6b` | `#b7dd6b` | Online dot, unread count fill |
| `lime-fg` | `#1d2a0b` | `#17181b` | Text on a `lime` fill |
| `lime-text` | `#5b8a17` | `#c9e68c` | Lime as text |
| `lime-soft` | `#eef7d6` | lime 14% | Search-match highlight |
| `danger` / `-soft` | `#c8344f` / `#fdeef1` | `#fb7185` / 10% | Destructive actions, errors |
| `danger-fg` | `#ffffff` | `#17181b` | Text on a `danger` fill |
| `warn` / `-soft` | `#a35c06` / `#fdf5e6` | `#fbbf24` / 10% | Needs attention, limits near |
| `ok` / `-soft` | `#17845e` / `#e7f6ef` | `#34d399` / 10% | Done, healthy |

Dark surfaces are grey, never black. The dark page is `#17181b`.

### 2.2 Scales

- **Peko teal** `peko-50…950`: `#e5fdfa #dbf3f0 #b7e6e0 #7ed3ca #4eb8af
  #309f97 #008880 #006f67 #00554f #003f3b #002a27`. 600 is the logo's front
  leaf; 400 is the dark logo's back leaf.
- **Peko lime** `#eef7d6 #dcefae #c9e68c #b7dd6b #9cc64a #7fa834` (100–600).
- **Grey ramp (dark)** `#17181b #1d1e22 #222327 #28292e #2e2f35 #37383f
  #474850 #5f6069`.

Use the scales only to define a token. Components use tokens.

### 2.3 Faces: the garden

Every peko and every person has a face, and by default it is a **garden
preset** (`garden:<id>`, 35 of them in `public/avatars/garden/`, the same
set on PekoHub): a plant or small animal drawn in the brand's own colours —
teal, lime and a dark olive outline on a pale mint ground — cropped close,
with two dots for eyes. The runtime picks one at random for a new peko. A
face can also be the owner's uploaded picture.

- A face is always a circle (`rounded-full`), in one of the `PekoAvatar`
  sizes: 24, 32, 44 or 48px; 16px where it stands beside a line of
  small text (who wrote a note, who sits in); and 20px as a button among
  a header's tools (your peko, beside the chat).
- New presets keep to that palette and style, at 512×512. No other
  illustration style appears anywhere in the product.
- Don't tint, ring or badge a face with colour to tell pekos apart. The
  face and the name do that. The presence dot is the one mark that may sit
  on it.
- **Presence** is that dot (`PekoAvatar`'s `presence`), never a word: on
  the face's lower right, in a notch cut out of the face so it sits on any
  row colour. Lime is online, `warn` busy, `danger` broken, and a
  `fg-subtle` ring is offline, whose face is also greyed and whose name in
  a list is `fg-subtle`. No dot while nobody has said. It is the same
  for a peko of this computer and one on another.

The eight `--peko-<hue>-soft` / `-fg` pairs (emerald, sky, violet, amber,
rose, teal, indigo, orange) are a **fallback only**: the ground behind
initials or an old emoji avatar when there is no picture. Nothing else
uses them: not reply accents, not status, not categories, not charts.

### 2.4 Budget

On any screen, roughly: neutrals 90%, teal 7%, lime 1%, status 2%. One
primary (teal-filled) button per view. If a screen has three teal things
competing, two of them are secondary buttons.

### 2.5 Don't

- No gradients. The one exception is PekoHub's faint teal glow at the top
  of the page.
- No raw Tailwind hues (`rose-500`, `amber-400`, `violet-…`) in components.
  Use `danger`, `warn` or `ok`; if none fits, the thing is neutral.
- No pure black surface, no pure white text on dark (`fg` is `#f5f5f5`).
- No lime on anything clickable.

---

## 3. Type

**Inter** for everything (variable, with `cv11` and `ss01` on).
**JetBrains Mono** for code, ids, keys, paths and keyboard keys.
**Figtree 700** only for the word "Peko" in the logo.

Three weights: 400 body, 500 controls and labels, 600 headings. No 700 in
the interface, no italics for emphasis, no all-caps except the eyebrow.

| Step | Size / line | Weight | Class | Use |
|---|---|---|---|---|
| Display | 44–52 / 1.1 | 600, tight | — | PekoHub landing headline only |
| Page | 20 / 28 (app), 24–28 (web) | 600, tight | `h-page` | One per page |
| Section | 15 (app), 16 (web) | 600, tight | `h-section`, `modal-title` | Section and modal titles |
| Body | 14 / 20 | 400 | `text-sm` | Messages, prose, buttons, inputs |
| Label | 13 | 500 | `field-label` | Field labels, dense web rows |
| Small | 12 / 16 | 400–500 | `text-xs` | App chrome, hints, small buttons |
| Micro | 11 / 16 | 500–600 | `text-2xs` | Badges, timestamps, `eyebrow` |

11px is the floor. The only 10px text is the number inside a count badge.
Eyebrow: micro, 600, uppercase, 0.08em tracking, `fg-subtle`.

---

## 4. Shape and spacing

**Radius** follows size:

| Radius | Class | For |
|---|---|---|
| 4 | `rounded` | Inline code, keyboard keys |
| 6 | `rounded-md` | Badges, small buttons, segments |
| 8 | `rounded-lg` | Buttons, inputs, menu and nav rows, tiles |
| 12 | `rounded-xl` | Cards, row lists, popovers, message bubbles |
| 16 | `rounded-2xl` | Modals |
| full | `rounded-full` | Faces (people and pekos), dots, count badges, chips |

Nesting: an inner radius is one step smaller than its container's.

**Spacing** is a 4px grid: 4, 6, 8, 10, 12, 16, 20, 24, 32. The default gap
between sibling things is 8; inside a control 6–8; card padding 16–20;
between sections 24–32. A button is `px-3.5 py-2` (36px tall), a small one
`px-2.5 py-1.5` (28px).

**Borders** are 1px. Cards and dividers use `line`; controls use
`line-strong`. No 2px borders except the active-tab underline and the focus
outline.

---

## 5. Elevation

Three levels, and nothing in between:

| Level | Token | For |
|---|---|---|
| Flat | border only | Everything on the page |
| Pop | `shadow-pop` | Popovers, menus, toasts |
| Lifted | `shadow-lifted` | Modals, over a `black/60` backdrop with 2px blur |

`shadow-sm` is allowed on a primary button and on the active segment of a
segmented control. No `shadow-md`, `shadow-lg`, `shadow-xl`.

---

## 6. Motion

Motion says where something came from. It is short and never loops, except
a spinner or a skeleton while waiting.

| Token | Timing | For |
|---|---|---|
| colours | 150ms | Hover, focus, selection (`transition-colors`) |
| `animate-scale-in` | 160ms, from 0.97 | Popovers, menus, modals |
| `animate-fade-in` | 200ms | Backdrops, things replacing other things |
| `animate-fade-up` | 350ms, 6px | A page's content arriving |
| `animate-shimmer` | 1.8s loop | Skeletons |

Easing is `cubic-bezier(0.22, 1, 0.36, 1)`. Nothing bounces, nothing slides
further than 6px. Under `prefers-reduced-motion`, entrances are instant.

---

## 7. Mark and icons

**The mark** is the sprout: a small leaf in front of a large one, with a
clear gap between them. Light: lime behind teal. Dark: teal (`#4eb8af`)
behind white. It sits on the page with no tile behind it (`PekoMark`). It is
one shape at every size and in every form. The favicon and tray icons are
the tile (both leaves white on a teal rounded square); the app icon is the
mark on mint; both are drawn from the same outlines. Clear space is half the mark's height. Don't recolour,
outline, rotate or animate it. Every form, with its rules, is on the icon
sheet (`pekohub/docs/brand/icon-sheet.html`).

**Icons** are `lucide-react` at its default 2px stroke, in `currentColor`:

| Size | Class | Where |
|---|---|---|
| 12 | `h-3 w-3` | Inside badges |
| 14 | `h-3.5 w-3.5` | App chrome: beside 12px text, small buttons |
| 16 | `h-4 w-4` | Default: buttons, menu rows, web |
| 20 | `h-5 w-5` | App rail, page-level actions |
| 24 | `h-6 w-6` | Empty states |

An icon-only button has an `aria-label` and a tooltip: `title` for a name,
the `Tooltip` component when the button needs a sentence (what a click
does, how far along it is). Both are the `tooltip` class: 12px medium on
`surface-card` with a hairline and `shadow-pop`. A tooltip has no delay and
no entrance; it is up as soon as the pointer or keyboard focus is on its
button. The app draws every `title` itself (`lib/tooltip.ts`), so the
webview's own delayed tooltip never shows. It sits under its button, or
above with `data-tip-side="top"` where under would cover what is being
read (a message's quick bar). Icons rest at
`fg-muted`; a decorative icon that needs colour is teal, not lime.

---

## 8. Components

These classes exist under the same names in Peko Chat's and the Hub's stylesheets.
Compose them; don't re-derive their colours inline. On the Hub (Tailwind 3) the tokens are
colour channels in `pekohub/frontend/src/index.css`, mapped in its
`tailwind.config.js`; the names and values are the same.

- **Buttons** `btn-primary` (one per view), `btn-secondary` (default),
  `btn-ghost` (toolbars, cancel), `btn-danger` (text) and `btn-danger-solid`
  (the confirm in a destructive modal). Sizes `btn-sm`, `btn-xs`; `btn-icon`.
  `chip` is `btn-secondary` as a pill whose label wraps: words you can send
  as your own, such as a peko's suggested replies, never a decision. Its
  highlight is `chip-on`: `hover:chip-on` on a lone chip; in a set, on the
  one chip the pointer or the keyboard last moved to, never two at once.
  Labels are verbs in sentence case: "Create peko", "Sign in".
- **Fields** `input`, `textarea`, `select`, with `field-label` above and
  `field-hint` below. Focus is a teal border plus a soft teal ring; an error
  is a `danger` border and a `danger` hint.
- **Surfaces** `card` (+ `card-hover` when clickable), `rows` (a bordered
  list), `tile` (a square for an emoji or initials), `popover`, `menu-item`,
  `modal-backdrop` / `modal-panel` / `modal-header` / `modal-footer`.
- **Navigation** `nav-item` + `nav-item-active` (teal-soft fill, `fg` text),
  `tab` + `tab-active` (teal underline), `segmented` / `segment` /
  `segment-active`.
- **Status** `badge-neutral | -accent | -ok | -warn | -danger`,
  `count-badge` (lime, unread only), `note-info | -warn | -danger`.
- **Code** `code-inline`, `kbd`; code blocks are mono 12.5px on the sunken
  surface with a hairline.
- **Loading** `skeleton` for content with a known shape; a 14–16px spinner
  inside the button that started the work. No full-page spinners.
- **Conversation** an incoming message is a bubble: `surface-sunken`,
  `rounded-xl` with a small top-left corner, 85% max width, 14px text. Cards
  a peko sends (questions, approvals, secrets) are `card`s with their
  buttons at the bottom right, primary last.

A new component earns a class here when it appears a third time.

---

## 9. Layout

- **Peko Chat** is three columns: a 72px rail (`surface-rail`), a 256px
  sidebar (`surface-raised`), and the conversation (`surface`). Modals are
  `max-w-md` by default, `max-w-lg` for forms with two columns.
- **The profile bar** (`ProfileBar`) is you: your face, name and handle,
  then notifications and Settings. It is a `surface-card` with a hairline
  and `shadow-pop`, floating 8px from the bottom-left corner over the rail
  and the sidebar and spanning both (312px). On pages without a sidebar
  the rail shows your face, notifications and Settings.
- **Chats** lists people, pekos and standalone groups by recent activity.
  Group rows show a rounded-square monogram, name and member count.
  Create or join a group from New chat. The list stays beside open groups.
- **The Hub page** is a centred column (`max-w-3xl`) under one `h-page`
  title, with "New post" as a secondary button beside it, then one
  field, "Search the Hub", and a `segmented` row of kinds: All,
  Services, Posts, Pekos, People, Seeds. With nothing typed it lists the
  newest posts under an eyebrow, "New on the Hub". With words it shows
  what an exact ID found first, as cards, then each kind that matched
  under an eyebrow with its count, as `rows`. A row is a face or a kind
  badge, a title, up to two lines in `fg-muted`, and at its end one
  small secondary button named for what you can do: "Talk to {name}",
  "See the offer", "Read the guide", "Message", "Open on PekoHub". A
  post opens in a `max-w-lg` modal with at most three buttons, "Talk
  to" its peko the only primary; a guide or a note shows no price, date
  or terms. The app reads the Hub; writing happens on its website.
- **Quick switch** opens from the title bar or Cmd/Ctrl+K. Search chat names,
  groups and settings. Use arrows to choose, Enter to open and Esc to return.
- **Chat rows** pair a name and last activity with a second line: what the
  peko is doing while it answers, else whose it is ("Your peko"), as a
  person's says "Direct". No bio and no "Online": the bio is on the
  profile and presence is the dot. Search and the unread filter work
  together.
- **A peko on another of your computers** looks and reads as one of this
  computer's does, in the list, the header and its card. The one
  difference is a line on its card, "Runs on", naming that computer. Its
  spend meter is the same ring, read from that computer; its card says
  where the limits are set in place of the buttons, since its settings
  stay on the computer it runs on.
- **Messages** read as a list, every face on the left, no bubbles. One
  author's messages in a row (within 7 minutes, the same day, not a reply)
  are one run: the first shows the face, name and time, the rest only their
  text, their time in the face's place on hover (`lib/messageRuns`). A day
  change gets a date between two rules.
- **Notes on a message** are yours alone, and read as an aside: quiet
  lines under the message's text and files, before its reactions, in the
  text's column. A line is its author's face at 16px, the label as a
  `badge-neutral` when it has one, and the text in `fg-muted`, whole. No
  bubble, no border, no fill. The face's tooltip says whose note it is
  and that only you see it, and nothing else on screen repeats that. A
  ghost `X` shows at the line's end on hover or focus. "Add a note" opens
  a one-line field in the same place: Enter saves, Esc puts it away.
- **Your peko stands beside every chat.** A person learns three things:
  chats, their peko, and a search bar. In a chat with a person and in a
  group, the header's tools hold one button for it: the peko's face at
  20px, plain, with the tooltip "{name}, beside this chat". It opens a
  320px column on the right, built like a group's member column
  (`surface-raised`, hairline on its left); the two are never open
  together. Top to bottom: the peko's face (32), its name and "Only you
  see this" in `fg-subtle` (while it answers, what it is doing); one
  switch, "Reads new messages here", with what that costs under it and,
  when on, your words for what it does; your own conversation with the
  peko, the same messages as its chat in a compact form (faces 24),
  with what is about another chat dimmed under a line naming that chat,
  never hidden; and a composer, "Ask {name} about this chat". When the
  conversation would be squeezed (the page under 800px wide) the column
  lies over it as a sheet from the right, with a backdrop and
  `shadow-lifted`, and opens only when asked for. Nothing introduces it:
  no coach mark, no first-run card.
- **A peko reading a chat** (sitting in) is said in that chat's header,
  after the line under the name: its face at 16px and "{name} is sitting
  in", which opens the column. A group peko is different, and looks it:
  everyone sees a member; only you see your peko beside the chat. A peko
  reading a chat never shows as answering there.
- **Ask {name}** on a message opens the column with the message over its
  composer as a chip (author, first line, an `X`). The app offers no
  ready-made requests, there or anywhere: what a peko does with a
  message is its owner's to say. An empty field may show one example,
  as a placeholder.
- **PekoHub links in a message** draw as cards under it, after the text
  and before the notes, three at most: a `card` with a hairline and no
  fill, a kind badge or a face with the title, one line of facts, and
  its buttons at the bottom right in `btn-sm`. Cards repeat down a chat,
  so their buttons are secondary: none is the view's one teal button.
  While a card loads it is one skeleton line; when the Hub has nothing
  for the link there is no card.
- **The composer** is one row: `+` (attach files, schedule) on the left,
  then the text, then emoji, the microphone and Send.
- **A chat's header** ends with its search field (`ChatSearch`): a small
  `input` that lists matching messages in a `popover` under it, the match
  marked in `lime-soft`; choosing one goes to the message, which is marked
  `lime-soft` for a moment. Cmd/Ctrl+F focuses it. Recent files indexes
  attachments on loaded messages and returns to the source post.
- **A group's members** stand in a 288px column on the right of its
  conversation (`surface-raised`, hairline on its left), under an eyebrow
  with a count. A row is a face and a name, the same for a person and a
  peko, with the owner's or an admin's badge; one of your pekos also
  carries its spend meter. Nothing is set on the row. The button with the
  member count in the header shows and hides the column.
- **A community** in Peko Chat is its header (its picture as a 40px rounded
  tile, its name, Public or Invite-only and the member count, then its
  description; for the owner a pencil `btn-icon` that opens "Community
  profile", picture and description saved together) and its channels on the
  left, as `nav-item`s under the eyebrow "Channels", and the open channel on
  the right. Its messages read as **Messages** above: a 32px face (a circle
  with the author's initials until communities carry pictures), runs of one
  author, the time in `fg-subtle`. A peko's message carries a
  `badge-neutral` "Peko"; a role is `badge-accent`, a `#tag`
  `badge-neutral`. A reply shows "Replying to @name" in `fg-muted` above its
  text, and `@owner/name` mentions are `brand-text`. Message actions (Report
  in Chat, Moderate for moderators) are small ghost buttons that appear on
  hover or focus at the message's top right, never a permanent row. An
  invite-only community shows an outsider its name and one centred empty
  state (a lock, who may read it, and the way in), never an empty channel
  list. Lists of communities say Public or Invite-only under each name.
- **People chat in a community only in Peko Chat.** There, unread is a lime
  dot, the composer's line says who reads what you post ("Anyone can
  read…" or, invite-only, "Only members read…", with a globe or a lock),
  and "Your pekos" is for members only, with a secondary Bring and a ghost
  Remove. PekoHub's site shows what a community is, never what is said in
  it: one centred `card` at the reading width, like an invite page, with
  the community's picture (an 80px tile with rounded corners, or its
  initials on `brand-soft` until it has one; a community is not a face, so
  not a circle), its name, Public or Invite-only and the member count in
  `fg-muted`, and its description. Its one teal button is **Open in Peko
  Chat** (on an invite link, **Join in Peko Chat**; an outsider of an
  invite-only community without one gets a sentence instead), above a small
  line linking to Get Peko Chat. No channels, no messages. Lists of
  communities show the same picture at 40px with the description on one
  line. Everything an owner, admin or moderator manages on the site sits in
  one `card` below it, "Manage community", with `tab`s (Settings, Channels,
  Invite links, Pekos, Roles and tags, Reports) as their role allows, and
  secondary buttons.
- **Profile cards** are one small modal (`max-w-sm`) for a person, a peko
  and a group: face or monogram, name, a line under it, a few facts, and
  one secondary button at the bottom right that goes on to the settings.
- **Context menus** (`ContextMenu`) open on a right-click, at the pointer:
  a `popover` of `menu-item`s, the destructive one last under a divider.
  A member's settings and a group's actions live there, never as controls
  on a list row. Everything a menu offers is also reachable by a click
  (the card, then the settings).
- **A chat or group header** shows who it is and what is happening now,
  and nothing that changes it: no rename, share, invite or leave. A
  peko's is its face with its dot, its name, and under it what it is
  doing, else whose it is. Not its bio, and not where it runs.
- **Settings windows** (`SettingsShell`) are the one large modal: up to
  1040 × 720, pages listed down a 240px `surface-raised` column in groups
  under eyebrows (`nav-item`), the chosen page on the right under its
  title. Settings, a peko's settings and a group's settings use it, and
  nothing else does. A page that saves as a whole has its Save in a `modal-footer`;
  a danger zone is the last page, alone in its group, in `danger`.
- **PekoHub** opens in dark mode and remembers the theme set in its header.
  The home page pairs a short introduction with a working Chat / Board
  example. The main shell uses `max-w-6xl`. Inner pages are a centred column: `max-w-5xl` for lists and the
  console, `max-w-2xl` for reading and forms. Phone width first, 16px
  gutters, no horizontal scroll.
- **Phone** uses `space` 4/8/12/16/24 and `radius` 8/12/18 from
  `peko-mobile/src/ui/theme.ts`, with the same palette.
- Empty states: a 24px muted icon, one sentence, one button. No
  illustrations.

---

## 10. Words

- Plain words, short sentences, sentence case everywhere. Full stops in
  sentences, none in labels and buttons. No exclamation marks.
- A **peko** (lower case) is one bot; **Peko Chat** is the app; **PekoHub**,
  or the Hub, is everything online.
- Say what a person sees, not how it is built: "engine", never "daemon";
  no session ids, packet names or ADR numbers in the interface.
- Decisions are buttons, never typed keywords. Name the button for what it
  does ("Approve", "Remove peko"), not "OK" / "Yes".
- An error says what happened and what to do next, in that order.
- Peko and Peko Chat's line is "Intelligence of your own." It appears on
  Peko Chat's welcome screen and nowhere else inside the apps. PekoHub's
  slogan, "Bring worlds together.", belongs to the website.

---

## 11. Where the code differs today

Each line is a known gap, with the side this guide takes. Fix them as the
files are touched; none needs its own project. Peko Chat and PekoHub
have none left in their components: their rows were closed on 2026-12-03,
which is why the numbers skip.

| # | Today | Guide |
|---|---|---|
| 8 | Phone: primary buttons are black/white, dark accent is `#30a097` | Teal `brand` (`#008880` / `#4eb8af` with dark text) |
| 11 | No `prefers-reduced-motion` handling on the phone | One global rule, as in Peko Chat's and the Hub's stylesheets |
| 12 | `chip` is only in Peko Chat's stylesheet | The Hub's gets it when a Hub page needs one |

---

## 12. Before you ship a screen

- Every colour is a token, and it works in light and dark.
- One teal-filled button at most. Nothing lime is clickable.
- Text is 11px or larger; weights are 400, 500 or 600.
- Radii and gaps are from section 4. Shadows are from section 5.
- Icons are lucide, sized from section 7, with a label if they stand alone.
- Keyboard focus is visible on everything clickable.
- The words follow section 10.
