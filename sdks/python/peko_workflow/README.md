# Peko Workflow SDK

Client SDK for **agent-authored workflows** (ADR-061): plain Python
files in a principal's workspace that call back into the peko daemon over IPC
to execute tools **with the calling peko's identity** — server-side principal
resolution, then the same dispatcher as any other call of that peko (trust
checks, tool ledger, audit).

The SDK is stdlib-only (`socket` + `json` + `os`) and holds no credentials and
no policy: everything it can do, the calling peko can do.

## Usage

```python
import peko_workflow as peko

# Glob runs as *your* principal: the daemon resolves the session key and
# checks the call against whom the run is for.
result = peko.tools.call("Glob", pattern="*.py", path="/some/dir")
print(result)  # the tool's structured result

try:
    peko.tools.call("Bash", command="rm -rf /")
except peko.ToolError as e:
    print(f"refused or failed: {e.content}")
```

## Running agents

```python
from peko_workflow import agent, parallel

summary = agent("Read docs/plan.md and summarize it in five lines.")

RISKS = {"type": "object", "required": ["risks"],
         "properties": {"risks": {"type": "array", "items": {"type": "string"}}}}

def review(path):
    return agent(f"Review {path} for security problems.", schema=RISKS)["risks"]

found = parallel(review, ["src/auth.py", "src/api.py", "src/db.py"])
```

`agent` runs one agent with the `Agent` tool and waits for its answer: its
final text, or with a JSON Schema the parsed JSON. An answer that does not fit
is sent back to the same agent with the reason, twice at most. `type`, `enum`,
`required`, `properties` and `items` are checked. It also takes `role`, `model`
and `path` (the same path continues a session). When the peko is at its limit
of live runs, `agent` waits up to 10 minutes for a free one.

`parallel(work, items, limit=6)` calls `work(item)` for every item, `limit` at
a time, and returns the results in order. Where a call failed the result is
`None` and the reason goes to stderr; when all failed the first error is
raised. The limit of live runs (20 unless changed) is shared with the peko's
conversations, so leave them room.

An agent without a usable answer raises `AgentError`. Each agent is a full run
and costs like one. Their sessions stay, under the calling session, as
`wf-<run>-<n>`.

## How long a call waits

`tools.call` waits until the tool is done, however long that takes, and
each thread's calls run beside the others'; the
workflow's or hook's own time limit still ends the script. While a call is
quiet the SDK checks that the engine is still there, and raises `DaemonError`
when it has stopped or restarted. To wait less, pass `_timeout` in seconds:

```python
peko.tools.call("ModelCall", _timeout=30, prompt="…")
```

Past `_timeout` the call raises `DaemonError`, but the engine is not told: the
tool may still finish, so do not repeat a call that changes something. (A plain
`timeout` goes to the tool as one of its parameters.)

## Workspace path defaults

fs/shell tools are pinned to the client's workspace (`PEKO_WORKSPACE`, else the
explicit `workspace=`, else the cwd) — the daemon's own fallback root predates
workflow processes and would otherwise resolve outside the principal's
workspace:

| Tool | Param | Default applied by the SDK |
|---|---|---|
| `Glob`, `Grep` | `path` (search root) | the workspace, when omitted |
| `Read`, `Write`, `Edit` | `path` (file) | relative paths joined onto the workspace |
| `Bash` | `cwd` | the workspace, when omitted |

Explicit absolute paths always pass through untouched.

Environment (injected by the daemon when it spawns a workflow process via the
`Workflow` tool — ADR-061 D6; when running a workflow by hand, set
`PEKO_SESSION_KEY` yourself and leave `PEKO_RUN_TOKEN` unset to use the
local-trust path):

| Variable | Meaning | Default |
|---|---|---|
| `PEKO_DAEMON_SOCK` | Daemon unix socket path | `$PEKO_HOME/run/daemon.sock`, else `~/.peko/run/daemon.sock` |
| `PEKO_SESSION_KEY` | Session key the daemon resolves to the owning principal (`agent:<name>:...`) | required — `DaemonError` if unset |
| `PEKO_WORKSPACE` | Workspace path handed to the tool context | current working directory |
| `PEKO_RUN_TOKEN` | Spawn-time run token authenticating each `ExecuteTool` callback (phase 2b) | unset — local-transport trust only |
| `PEKO_ACTING_FOR` | Whom the run is for (`user:local`, `visitor:local:<id>`, …), set by the engine from the run, never from the workflow's arguments; read it with `peko_workflow.acting_for()` | unset outside a `Workflow` run or turn hook |
| `PEKO_ACTING_FOR_TRUST` | That actor's standing, `owner` or `untrusted`; `peko_workflow.acting_for_trust()` | unset outside a `Workflow` run or turn hook |

For finer control (explicit socket/session, reuse across processes):

```python
from peko_workflow import Client

with Client(session_key="agent:researcher:cli:default") as client:
    payload = client.execute_tool("Glob", {"pattern": "*.rs"})
    # payload: {"type": "tool_executed", "request_id": N, "content": str,
    #           "result": <json>, "success": bool, "truncated": bool}
    print(payload["content"])  # display text, even on failure
```

## Wire shape

One JSON datagram per message over the daemon's unix socket. The client binds
its own temporary socket path (the daemon learns it from the request datagram
and replies there) and validates the connection with a `ping` on connect —
mirroring the Rust `DaemonClient`.

```json
{"type": "execute_tool", "request_id": 1, "tool_name": "Glob",
 "params": {"pattern": "*.py"}, "session_key": "agent:researcher:cli:default",
 "workspace": "/path/to/workspace", "run_token": "<optional, phase 2b>"}
```

```json
{"type": "tool_executed", "request_id": 1, "content": "...",
 "result": {"matches": ["a.py"]}, "success": true, "truncated": false}
```

`success: false` covers tool errors *and* refused calls (a refusal
surfaces as data, not a transport error). An invalid or
expired `run_token` instead answers with a transport-level
`{"type": "error", ...}` packet (raised as `DaemonError`). Results larger
than the 60 000-byte datagram budget arrive with `truncated: true`, `content`
clipped with a `[truncated by peko: ...]` marker, and `result: null`.

## Platform support

macOS and Linux (unix datagram sockets). On Windows the engine listens on a
named pipe (`\\.\pipe\peko-<user>`, ADR-038), which the SDK does not speak yet:
calling a tool there raises `DaemonError`.

## License

MIT OR Apache-2.0, at your option.
