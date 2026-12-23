"""Thin IPC client for the peko daemon's `ExecuteTool` surface (ADR-061).

Wire shape (one JSON datagram per message over a unix socket):

    request:  {"type": "execute_tool", "request_id": N, "tool_name": str,
               "params": {...}, "session_key": str, "workspace": str,
               "run_token": str?}        # phase 2b — see below
    response: {"type": "tool_executed", "request_id": N, "content": str,
               "result": <any json>, "success": bool, "truncated": bool}
         or   {"type": "error", "request_id": N, "message": str}

Attribution is server-side: the daemon resolves the principal from
`session_key` and checks each call against whom the run acts for. The SDK holds no credentials and no policy —
everything it can do, the calling peko can do.

Phase 2b (ADR-061 D6): when the daemon spawns a workflow via the
`Workflow` tool it injects `PEKO_RUN_TOKEN`; the client echoes it as
`run_token` on every request. The daemon validates it (unknown /
expired / session-mismatched tokens are refused with an error packet).
"""

from __future__ import annotations

import itertools
import json
import os
import socket
import tempfile
import threading
import time

MAX_PACKET_SIZE = 60_000  # peko-protocol MAX_PACKET_SIZE; datagrams above this are refused
_RECV_BUFFER = 65_536
_PING_TIMEOUT_SECS = 2.0
_SEND_TIMEOUT_SECS = 60.0  # how long a busy engine may take to accept a request

# A tool call may take as long as the tool does. While it is quiet the
# client asks the engine every `_QUIET_SECS` whether it is still there, and
# gives up after `_MAX_UNANSWERED` pings without a word.
_QUIET_SECS = 10.0
_MAX_UNANSWERED = 3

_SOCK_ENV = "PEKO_DAEMON_SOCK"
_HOME_ENV = "PEKO_HOME"
_SESSION_KEY_ENV = "PEKO_SESSION_KEY"
_WORKSPACE_ENV = "PEKO_WORKSPACE"
_RUN_TOKEN_ENV = "PEKO_RUN_TOKEN"

_ENGINE_GONE = "the engine stopped before it answered; the call may have finished or not"

_bind_counter = itertools.count()

# Server-side fs/shell tools are constructed with a fallback root that
# predates workflow processes, so a workflow's omitted or relative path
# would resolve outside the principal's workspace. The SDK pins these
# params to the client workspace (`PEKO_WORKSPACE` or `workspace=`).
_ROOT_DIR_TOOLS = frozenset({"Glob", "Grep"})  # `path` = search root dir
_FILE_PATH_TOOLS = frozenset({"Read", "Write", "Edit"})  # `path` = the file
_CWD_TOOLS = frozenset({"Bash"})  # `cwd` = working directory


class DaemonError(RuntimeError):
    """Transport-level failure: daemon unreachable, oversized packet, timeout, error packet."""


class ToolError(RuntimeError):
    """The daemon answered the tool call with `success: false`.

    Covers both tool-level errors and refused calls (the
    fail-closed path surfaces as data, not a transport error).
    """

    def __init__(self, tool_name: str, content: str, truncated: bool = False):
        self.tool_name = tool_name
        self.content = content
        self.truncated = truncated
        super().__init__(f"{tool_name}: {content}")


_ACTING_FOR_ENV = "PEKO_ACTING_FOR"
_ACTING_FOR_TRUST_ENV = "PEKO_ACTING_FOR_TRUST"


def acting_for() -> str | None:
    """Whom this run is for, as the engine stamped it: `user:local` for the
    owner, `visitor:local:<id>` for a visitor, and so on.

    The engine sets it from the run, never from the workflow's arguments,
    so a script that serves one person (their account, their orders) keys
    on this rather than on an id the conversation passed in. `None` when
    the script was not started by the `Workflow` tool or a turn hook.
    """
    return os.environ.get(_ACTING_FOR_ENV) or None


def acting_for_trust() -> str | None:
    """The standing of `acting_for()`: `owner` or `untrusted`."""
    return os.environ.get(_ACTING_FOR_TRUST_ENV) or None


def default_socket_path() -> str:
    """`PEKO_DAEMON_SOCK` override, else `$PEKO_HOME/run/daemon.sock`, else `~/.peko/run/daemon.sock`."""
    override = os.environ.get(_SOCK_ENV)
    if override:
        return override
    home = os.environ.get(_HOME_ENV)
    base = home if home else os.path.join(os.path.expanduser("~"), ".peko")
    return os.path.join(base, "run", "daemon.sock")


class Client:
    """One datagram-socket connection to the local peko daemon.

    Mirrors the Rust `DaemonClient` (`peko-rs/core/src/ipc/connection.rs`):
    the client binds its own temporary socket path — the daemon learns it
    from the request datagram and sends the reply there — then validates
    the connection with a ping. macOS and Linux only: on Windows, where
    the engine listens on a named pipe, `connect()` raises `DaemonError`.

    `timeout` limits every tool call, in seconds; by default a call waits
    until the tool is done or the engine is gone. Threads may share a
    client; their calls run one after another.
    """

    def __init__(
        self,
        socket_path: str | None = None,
        session_key: str | None = None,
        workspace: str | None = None,
        run_token: str | None = None,
        timeout: float | None = None,
    ):
        self.socket_path = socket_path or default_socket_path()
        self.session_key = session_key or os.environ.get(_SESSION_KEY_ENV)
        self.workspace = workspace or os.environ.get(_WORKSPACE_ENV) or os.getcwd()
        self.run_token = run_token or os.environ.get(_RUN_TOKEN_ENV)
        self.timeout = timeout
        self._request_ids = itertools.count(1)
        self._sock: socket.socket | None = None
        self._bind_path: str | None = None
        self._lock = threading.Lock()

    def connect(self) -> Client:
        """Bind the local reply socket and validate the daemon with a ping."""
        if os.name == "nt":
            raise DaemonError(
                "calling tools from a workflow or hook is not supported on Windows yet"
            )
        if not os.path.exists(self.socket_path):
            raise DaemonError(f"daemon socket does not exist: {self.socket_path}")

        self._bind_path = os.path.join(
            tempfile.gettempdir(),
            f"peko_workflow_{os.getpid()}_{next(_bind_counter)}.sock",
        )
        if os.path.exists(self._bind_path):
            os.unlink(self._bind_path)

        sock = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
        sock.bind(self._bind_path)
        try:
            # The default SO_RCVBUF on macOS is small enough that large
            # responses are silently dropped; mirror the Rust client's bump.
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 262_144)
        except OSError:
            pass
        self._sock = sock

        pong = self._roundtrip({"type": "ping", "request_id": 0}, timeout=_PING_TIMEOUT_SECS)
        if pong.get("type") != "pong":
            raise DaemonError(f"unexpected handshake response: {pong!r}")
        return self

    def close(self) -> None:
        if self._sock is not None:
            self._sock.close()
            self._sock = None
        if self._bind_path is not None and os.path.exists(self._bind_path):
            os.unlink(self._bind_path)
            self._bind_path = None

    def __enter__(self) -> Client:
        return self.connect()

    def __exit__(self, *_exc) -> None:
        self.close()

    def execute_tool(self, tool_name: str, params: dict, timeout: float | None = None) -> dict:
        """Execute `tool_name` synchronously and return the `tool_executed` payload.

        Waits until the tool is done, or for at most `timeout` seconds (else
        the client's `timeout`). Past the limit it raises `DaemonError`; the
        engine is not told, so the tool may still finish its work.

        The payload carries `content` (display text), `result` (structured
        value, null when truncated), `success`, and `truncated`. Callers
        normally use `peko_workflow.tools.call`, which unwraps this.
        """
        if not self.session_key:
            raise DaemonError(
                "no session_key: pass Client(session_key=...) or set "
                f"{_SESSION_KEY_ENV} (the daemon injects it when it spawns a workflow)"
            )
        params = self._with_workspace_defaults(tool_name, params)
        request = {
            "type": "execute_tool",
            "request_id": next(self._request_ids),
            "tool_name": tool_name,
            "params": params,
            "session_key": self.session_key,
            "workspace": self.workspace,
        }
        if self.run_token:
            # ADR-061 D6: authenticate the callback independently of
            # transport trust. The daemon validates the token against
            # its in-memory registry.
            request["run_token"] = self.run_token
        return self._roundtrip(request, timeout=self.timeout if timeout is None else timeout)

    def _with_workspace_defaults(self, tool_name: str, params: dict) -> dict:
        """Pin fs/shell tools to the client workspace (ADR-061).

        `Glob`/`Grep` get their search-root `path` defaulted to the
        workspace; `Read`/`Write`/`Edit` get a relative file `path`
        joined onto the workspace; `Bash` gets `cwd` defaulted. Explicit
        absolute paths always pass through untouched.
        """
        if not self.workspace:
            return params
        params = dict(params)
        if tool_name in _ROOT_DIR_TOOLS:
            params.setdefault("path", self.workspace)
        elif tool_name in _FILE_PATH_TOOLS:
            path = params.get("path")
            if isinstance(path, str) and path and not os.path.isabs(path):
                params["path"] = os.path.join(self.workspace, path)
        elif tool_name in _CWD_TOOLS:
            params.setdefault("cwd", self.workspace)
        return params

    def _roundtrip(self, request: dict, timeout: float | None) -> dict:
        if self._sock is None:
            raise DaemonError("not connected — call connect() first")
        payload = json.dumps(request).encode("utf-8")
        if len(payload) > MAX_PACKET_SIZE:
            raise DaemonError(
                f"request is {len(payload)} bytes, exceeds the {MAX_PACKET_SIZE}-byte packet budget"
            )
        # One at a time: another thread would take this call's answer.
        with self._lock:
            return self._send_and_wait(request["request_id"], payload, timeout)

    def _send_and_wait(self, request_id: int, payload: bytes, timeout: float | None) -> dict:
        deadline = None if timeout is None else time.monotonic() + timeout
        engine = self._engine_mark()
        self._sock.settimeout(_SEND_TIMEOUT_SECS if timeout is None else timeout)
        self._sock.sendto(payload, self.socket_path)
        unanswered = 0
        while True:
            wait = _QUIET_SECS
            if deadline is not None:
                wait = min(wait, max(deadline - time.monotonic(), 0.001))
            self._sock.settimeout(wait)
            try:
                data = self._sock.recv(_RECV_BUFFER)
            except socket.timeout:
                if deadline is not None and time.monotonic() >= deadline:
                    raise DaemonError(f"daemon did not answer within {timeout}s") from None
                if unanswered >= _MAX_UNANSWERED or self._engine_mark() != engine:
                    raise DaemonError(_ENGINE_GONE) from None
                self._ask_alive()
                unanswered += 1
                continue
            unanswered = 0
            response = json.loads(data.decode("utf-8"))
            if response.get("request_id") != request_id:
                continue  # stray datagram (heartbeat, other request)
            if response.get("type") == "error":
                raise DaemonError(response.get("message", "unknown daemon error"))
            return response

    def _engine_mark(self) -> tuple | None:
        """Tells one run of the engine from the next: each makes its own socket file."""
        try:
            stat = os.stat(self.socket_path)
        except OSError:
            return None
        return (stat.st_ino, stat.st_ctime_ns)

    def _ask_alive(self) -> None:
        """Ping without waiting; the pong is read like any other datagram."""
        ping = json.dumps({"type": "ping", "request_id": 0}).encode("utf-8")
        try:
            self._sock.sendto(ping, self.socket_path)
        except (ConnectionRefusedError, FileNotFoundError):
            raise DaemonError(_ENGINE_GONE) from None
        except OSError:
            pass  # too busy to take it: counts as a ping without an answer
