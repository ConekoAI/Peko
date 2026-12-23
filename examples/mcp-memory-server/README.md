# MCP Memory Server with Reserved Parameters

This example demonstrates MCP tools with reserved parameter injection for agent-isolated memory storage.

## Overview

This MCP server provides simple key-value memory storage that is automatically isolated per agent using reserved parameter injection.

## How It Works

1. **Tool Definition**: The `memory_store` tool declares optional `agent_id` and `session_id` parameters
2. **Server definition**: `server.json` says how to start the server and which parameters Peko fills in
3. **Auto-Isolation**: Keys are automatically prefixed with the agent ID, ensuring isolation

## Files

- `server.js` - MCP server implementation (the @modelcontextprotocol/sdk server with `memory_store`, `memory_retrieve`, `memory_list`, `memory_delete` tools)
- `server.json` - how Peko starts the server, and its reserved parameters

## Configuration

`server.json` sits beside the server:

```json
{
  "schema_version": 1,
  "transport": { "type": "stdio", "command": "node", "args": ["server.js"] },
  "startup": "auto",
  "reserved_parameters": {
    "agent_id": { "source": "runtime", "field": "agent_id" },
    "session_id": { "source": "runtime", "field": "session_id" }
  }
}
```

`"startup": "auto"` starts the server when the peko first needs its tools.
[Reserved parameters](../../docs/mcp/RESERVED_PARAMETERS.md) are filled in by
Peko on every call and hidden from the model.

## What the LLM Sees

```json
{
  "name": "memory_store",
  "description": "Store a value in memory",
  "inputSchema": {
    "type": "object",
    "properties": {
      "key": { "type": "string", "description": "Memory key" },
      "value": { "type": "string", "description": "Value to store" }
    },
    "required": ["key", "value"]
  }
}
```

Note: `agent_id` and `session_id` are NOT visible to the LLM!

## What the Server Receives

When agent `agent_abc123` calls `memory_store({"key": "user_name", "value": "Alice"})`,
the server receives:

```json
{
  "key": "user_name",
  "value": "Alice",
  "agent_id": "agent_abc123",
  "session_id": "sess_xyz789"
}
```

## Running

Copy this folder into the peko's own folder (`peko show <name>` prints it) and
install its dependency:

```bash
cp -R examples/mcp-memory-server <peko folder>/mcp/mcp-memory-server
cd <peko folder>/mcp/mcp-memory-server && npm install
```

The peko's next message picks the server up. To check, ask the peko to run
`MCP {"action":"status"}`. The tools are named
`mcp__mcp-memory-server__memory_store` and so on; the model sees only `key` and
`value`.

What is stored lives in the server's memory and is gone when it stops.

To try the server without Peko, run it with any MCP client:

```bash
node examples/mcp-memory-server/server.js
```

## See also

- [MCP in Peko](../../docs/mcp/MCP.md) and its [quick start](../../docs/mcp/QUICK_START.md)
- [Reserved parameters](../../docs/mcp/RESERVED_PARAMETERS.md)
