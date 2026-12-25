"""peko-workflow — client SDK for agent-authored workflows (ADR-061 phase 1).

A workflow is a plain Python file in a principal's workspace that calls back
into the daemon over IPC to execute tools with the calling peko's identity.
"""

from . import tools
from .agents import AgentError, agent, parallel
from .client import (
    Client,
    DaemonError,
    ToolError,
    acting_for,
    acting_for_trust,
    default_socket_path,
)

__all__ = [
    "AgentError",
    "Client",
    "DaemonError",
    "ToolError",
    "acting_for",
    "acting_for_trust",
    "agent",
    "default_socket_path",
    "parallel",
    "tools",
]
__version__ = "0.2.0"
