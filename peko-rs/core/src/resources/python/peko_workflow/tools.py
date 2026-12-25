"""The `peko.tools.call(...)` facade over a client connected on first use."""

from __future__ import annotations

import threading

from .client import Client, ToolError

# A client answers one call at a time, so each thread has its own.
_local = threading.local()


def default_client() -> Client:
    """This thread's client, connected on first use from the environment.

    Reads `PEKO_DAEMON_SOCK` (or the default socket path), `PEKO_SESSION_KEY`,
    `PEKO_WORKSPACE`, and `PEKO_RUN_TOKEN` — the variables the daemon injects
    when it spawns a workflow process.
    """
    client = getattr(_local, "client", None)
    if client is None:
        client = _local.client = Client().connect()
    return client


def close_client() -> None:
    """Close this thread's client, if it has one; the next call opens another."""
    client = getattr(_local, "client", None)
    if client is not None:
        _local.client = None
        client.close()


def call(name: str, _client: Client | None = None, _timeout: float | None = None, **params):
    """Execute tool `name` as the calling principal.

    Returns the tool's structured result (`tool_executed.result`). Raises
    `ToolError` when the daemon reports `success: false` (tool error or
    refused call) and `DaemonError` on transport failure.

    Waits as long as the tool takes. `_timeout` limits that, in seconds;
    past it the call raises `DaemonError`, and the tool may still finish.
    A plain `timeout` is a parameter of the tool.
    """
    client = _client or default_client()
    response = client.execute_tool(name, params, timeout=_timeout)
    if not response.get("success", False):
        raise ToolError(
            name,
            response.get("content", ""),
            truncated=response.get("truncated", False),
        )
    return response.get("result")
