# Orca

This package is an official Orca manifest v2 declarative plugin. It contributes an MCP server through `contributes.mcpServers`; it does not add an Orca runtime extension.

## Per-run configuration

`orca-plugin.json` is a per-run manifest template. Before installation, replace all three `env` values with values copied from the active Forseti run's **Activity** command:

- `FORSETI_DATABASE`: absolute path to the Forseti database on the host running the Orca agents.
- `FORSETI_RUN_ID`: the run UUID.
- `FORSETI_AGENT_ID`: the coordinator or worker agent ID in that run.

Orca's documented `env` values are static, public, and specific to the host running the agents; they are not secret expansion expressions. Do not rely on undocumented Orca `${...}` expansion or inheritance of the host environment. Install `forseti-mcp` on that same host's `PATH`, and keep the database path local to that host.

Validate the manifest and install it with Orca's plugin tooling, then restart affected agent sessions:

```sh
orca plugin validate plugins/orca
```

## Multiple agents

Add one MCP entry per agent with a distinct `name` and per-entry `env` values. For example, duplicate the `mcpServers` entry as `forseti-researcher` with `FORSETI_AGENT_ID` set to `researcher`. Restart affected sessions after changing the manifest.
