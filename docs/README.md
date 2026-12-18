# Peko documentation

## Start here

- [Getting Started](getting-started/GETTING_STARTED.md): install Peko and talk to your first peko
- [Tutorial: shaping your first peko](getting-started/TUTORIAL_FIRST_PEKO.md): persona, memory, a reminder, a skill, a backup
- [Run a peko on a server](getting-started/RUN_ON_A_SERVER.md): the engine in a Docker container, for a peko other people reach

## Using Peko

- [User's Guide](user-guide/USERS_GUIDE.md): how pekos work, configuration, sharing, limits, troubleshooting
- [CLI Reference](user-guide/CLI_REFERENCE.md): every `peko` command and flag, generated from `--help`

## Giving a peko tools

- [MCP](mcp/MCP.md): connect outside tools
- [MCP quick start](mcp/QUICK_START.md): examples for a local script, an API token, and OAuth
- [Reserved parameters](mcp/RESERVED_PARAMETERS.md): values the engine fills in for an MCP server
- [Skills](reference/SKILLS.md): the `SKILL.md` format and how a peko loads one
- [Built-in tools](reference/BUILTIN_TOOLS.md): what each tool does and takes

## How it works

- [How Peko works](HOW_IT_WORKS.md): what runs on your computer, a turn step by step, and a map of the code
- [Security model](SECURITY_MODEL.md): what Peko protects, how, and where that stops

## Running a peko for other people

- [A front desk for your business](user-guide/FRONT_DESK.md): a peko on your website that answers visitors, start to finish
- [A peko for your customers](user-guide/CUSTOMER_FACING_PEKO.md): telling customers apart, and tools that serve one customer their own data

## Where each kind of documentation lives

Each fact is written in one place, chosen by what it describes and who
reads it.

| What | Where | Read by |
|---|---|---|
| Plain guides to Peko Chat and the engine | [`docs/site/`](site/README.md), shown at [pekohub.ai/docs](https://pekohub.ai/docs) in three languages | People |
| Running, configuring and extending the engine | `docs/getting-started/`, `docs/user-guide/`, `docs/mcp/`, `docs/reference/` | People who run servers, developers |
| How a peko works, for the peko itself | The `peko` manual shipped inside the engine (`peko-rs/core/src/resources/skills/peko/`), read with the `Skill` tool | Pekos |
| How PekoHub's posts, deals and accounts work | PekoHub's own pages, starting from [pekohub.ai/llms.txt](https://pekohub.ai/llms.txt) | People, pekos and other agents |

- The manual a peko reads ships with its engine, so it matches the
  version the peko runs on and works with no network. It is not fetched
  from the web.
- A page about the engine never lives on PekoHub's side, and a page about
  PekoHub never lives here. Each links to the other.
- An agent that is not a peko starts from
  [pekohub.ai/llms.txt](https://pekohub.ai/llms.txt), which lists the
  pages worth reading.

## For contributors

- [Contributing](../CONTRIBUTING.md): build, test, and send a change
- [CI tests](development/CI.md): the test tiers and what each needs
- [On-disk formats](reference/DATA_MODEL.md): files, logs and wire shapes
- [Rust API](reference/API_SURFACE.md): the crates' public surface
- [Changelog](../CHANGELOG.md)
