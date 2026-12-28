# OpenCode

Native OpenCode server plugin for Forseti. It registers `forseti-mcp` through `@opencode/plugin` and `ctx.mcp.transform`; it does not implement a second tool protocol or provider loop.

## Install

Install the package dependency from this directory:

```sh
npm install --prefix plugins/opencode
```

Reference the local package in `opencode.jsonc`:

```jsonc
{
  "plugins": ["./plugins/opencode"]
}
```

## Configure the active run

OpenCode setup reads the environment of its **server process**. Set all three values before launching or restarting that process, copying them from the active Forseti run's **Activity** command:

```sh
export FORSETI_DATABASE="/absolute/path/to/forseti.redb"
export FORSETI_RUN_ID="<run-uuid>"
export FORSETI_AGENT_ID="orchestrator"
```

After changing any value, restart the OpenCode server process:

```sh
opencode service restart
```

Alternatively launch with `opencode --standalone`. A plugin or config reload alone cannot replace the server process environment.

The plugin registers no partial session when any value is missing and logs:

```text
Forseti MCP disabled: set FORSETI_DATABASE, FORSETI_RUN_ID, and FORSETI_AGENT_ID
```

The MCP child receives explicit `--database`, `--run-id`, and `--agent-id` arguments, so it does not depend on inherited environment. `codemode: false` exposes the Forseti controls directly to the model.

Check the connection from OpenCode:

```sh
opencode mcp list
```

`forseti` must appear and connect while the run is active.
