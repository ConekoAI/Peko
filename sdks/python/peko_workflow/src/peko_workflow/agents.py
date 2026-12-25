"""Run agents from a workflow: one with `agent`, many at once with `parallel`."""

from __future__ import annotations

import itertools
import json
import sys
import threading
import time
import uuid

from . import tools
from .client import ToolError

# How long to wait for a free run when the peko is at its limit of live runs.
_BUSY_WAIT_SECS = 600.0
_BUSY_RETRY_SECS = 5.0
# How often an agent may correct an answer that does not fit the schema.
_SCHEMA_RETRIES = 2

_run = uuid.uuid4().hex[:8]
_numbers = itertools.count(1)


class AgentError(RuntimeError):
    """The agent did not give a usable answer."""


def agent(prompt: str, *, schema: dict | None = None, role: str | None = None,
          model: str | None = None, path: str | None = None):
    """Run one agent and return its answer, however long it takes.

    The agent sees only `prompt`. Without `schema` the answer is its final
    text. With a JSON Schema it is the parsed JSON; an agent whose answer does
    not fit is told why and asked again. Checked are `type`, `enum`,
    `required`, `properties` and `items`; the agent sees the whole schema.

    `role` and `model` are as for the `Agent` tool. `path` names the agent's
    session, a new one by default; the same path again continues it.

    Raises `AgentError` when there is no usable answer, `ToolError` when the
    run is refused or fails, `DaemonError` when the engine is gone.
    """
    path = path or f"wf-{_run}-{next(_numbers)}"
    if schema is None:
        return _ask(prompt, path, role, model)
    message = (
        f"{prompt}\n\nEnd with only a JSON value that fits this JSON Schema, "
        f"with no text around it:\n{json.dumps(schema)}"
    )
    for _ in range(_SCHEMA_RETRIES + 1):
        text = _ask(message, path, role, model)
        try:
            value = _parse(text)
            _check(value, schema, "the answer")
            return value
        except ValueError as e:
            problem = str(e)
        message = (
            f"Your last answer cannot be used: {problem}. Give it again as only "
            f"a JSON value that fits this JSON Schema:\n{json.dumps(schema)}"
        )
    raise AgentError(f"agent {path}: {problem}")


def parallel(work, items, *, limit: int = 6) -> list:
    """Call `work(item)` for every item, at most `limit` at a time.

    Returns the results in the order of `items`. Where a call failed the
    result is `None` and the reason is printed to stderr, which the peko
    reads; when every call failed, the first error is raised.
    `work` may run several agents one after another.
    """
    items = list(items)
    results = [None] * len(items)
    errors: dict = {}
    queue = iter(range(len(items)))
    lock = threading.Lock()

    def worker():
        try:
            while True:
                with lock:
                    i = next(queue, None)
                if i is None:
                    return
                try:
                    results[i] = work(items[i])
                except Exception as e:  # noqa: BLE001 - reported below
                    errors[i] = e
        finally:
            tools.close_client()

    # Daemon threads, so that an interrupted script ends.
    threads = [
        threading.Thread(target=worker, daemon=True)
        for _ in range(min(max(limit, 1), len(items)))
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    for i in sorted(errors):
        print(f"parallel: item {i + 1} of {len(items)} failed: {errors[i]}", file=sys.stderr)
    if errors and len(errors) == len(items):
        raise errors[min(errors)]
    return results


def _ask(prompt: str, path: str, role: str | None, model: str | None) -> str:
    params = {"action": "new", "path": path, "prompt": prompt, "wait": True}
    if role:
        params["role"] = role
    if model:
        params["model"] = model
    give_up = time.monotonic() + _BUSY_WAIT_SECS
    while True:
        try:
            result = tools.call("Agent", **params)
            break
        except ToolError as e:
            # Refused before it started, so asking again repeats nothing.
            if "ConcurrentLimitExceeded" not in e.content or time.monotonic() > give_up:
                raise
            time.sleep(_BUSY_RETRY_SECS)
    if result is None:
        raise AgentError(
            f"agent {path}: its answer is too long to pass on (over 60 KB); "
            "have it write a file and answer with the path"
        )
    if result.get("needs_input"):
        raise AgentError(f"agent {path} stopped to ask: {json.dumps(result.get('questions'))}")
    if "output" not in result:
        raise AgentError(f"agent {path} gave no answer: {json.dumps(result)}")
    return result["output"]


def _parse(text: str):
    """The JSON value in `text`, also when prose or a code fence is around it."""
    try:
        return json.loads(text)
    except ValueError:
        pass
    decoder = json.JSONDecoder()
    best, size = None, 0
    i = 0
    while i < len(text):
        if text[i] in "{[":
            try:
                value, end = decoder.raw_decode(text, i)
            except ValueError:
                pass
            else:
                # Prose may hold a small one ("[1]"); the answer is the longest.
                if end - i > size:
                    best, size = value, end - i
                i = end
                continue
        i += 1
    if not size:
        raise ValueError("it holds no JSON")
    return best


_TYPES = {
    "object": dict,
    "array": list,
    "string": str,
    "boolean": bool,
    "null": type(None),
    "number": (int, float),
    "integer": int,
}


def _is(value, name: str) -> bool:
    if isinstance(value, bool) and name != "boolean":
        return False
    return isinstance(value, _TYPES.get(name, object))


def _check(value, schema, where: str) -> None:
    if not isinstance(schema, dict):
        return
    kinds = schema.get("type")
    if kinds:
        kinds = [kinds] if isinstance(kinds, str) else kinds
        if not any(_is(value, kind) for kind in kinds):
            raise ValueError(f"{where} must be of type {' or '.join(kinds)}")
    if "enum" in schema and value not in schema["enum"]:
        raise ValueError(f"{where} must be one of {json.dumps(schema['enum'])}")
    if isinstance(value, dict):
        for key in schema.get("required", []):
            if key not in value:
                raise ValueError(f'{where} lacks "{key}"')
        for key, sub in schema.get("properties", {}).items():
            if key in value:
                _check(value[key], sub, f'{where}\'s "{key}"')
    if isinstance(value, list) and "items" in schema:
        for i, item in enumerate(value):
            _check(item, schema["items"], f"item {i + 1} of {where}")
