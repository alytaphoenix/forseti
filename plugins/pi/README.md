# pi

Native pi extension for Forseti. It registers the MCP server with `pi.registerMcpServer` and adds a `/forseti` configuration-status command. It starts no process, socket, timer, or watcher itself and has no runtime dependencies.

## Install

Install the package:

```sh
pi install ./plugins/pi
```

For a one-run load without installing:

```sh
pi -e ./plugins/pi
```

## Configure the active run

Set all three values in the environment **before launching pi**, copying them from the active Forseti run's **Activity** command:

```sh
export FORSETI_DATABASE="/absolute/path/to/forseti.redb"
export FORSETI_RUN_ID="<run-uuid>"
export FORSETI_AGENT_ID="orchestrator"
```

The extension registers `forseti` during extension load, so pi connects it at session start and re-registers it on reload. A reload reproduces the same process environment. After changing any value, **quit and relaunch pi**; `/reload` alone cannot replace `process.env`.

Check configuration from inside pi:

```text
/forseti
```

When configured, it reports `Forseti MCP registered for <agent_id>` at information level. When incomplete, it reports:

```text
Forseti MCP is not configured; set FORSETI_DATABASE, FORSETI_RUN_ID, and FORSETI_AGENT_ID
```

at warning level. Use `/mcp` in the TUI to inspect the `forseti` connection state. The MCP child receives explicit `--database`, `--run-id`, and `--agent-id` arguments, and the server is registered with `exposure: "direct"`.
