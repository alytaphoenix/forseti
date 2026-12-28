# Herdr

Herdr's native plugin API cannot declaratively contribute MCP servers. This package installs an executable action that writes a standard workspace-local `.mcp.json` entry for `forseti-mcp`. It uses no private Herdr socket method.

## Install

Install from GitHub using the plugin source `owner/repo/plugins/herdr`. That layout preserves the repository root at `../..`, so the manifest's build command installs the Forseti binaries from the repository.

For a local checkout, `herdr plugin link` does not execute the manifest build command. Build and install the binaries from the repository root first, then link the plugin:

```sh
cargo install --path . --bins
herdr plugin link "$PWD/plugins/herdr"
herdr plugin action list --plugin forseti.orchestrator
```

## Attach a run

Export the active run values copied from Forseti **Activity** before invoking the action:

```sh
export FORSETI_DATABASE="/absolute/path/to/forseti.redb"
export FORSETI_RUN_ID="<run-uuid>"
# Optional. When unset, the action uses the focused pane's agent name.
export FORSETI_AGENT_ID="researcher"
```

Name each Herdr agent to match the Forseti worker or coordinator ID it represents. Invoke the action in each workspace or pane:

```sh
herdr plugin action invoke forseti.orchestrator.attach
```

The action reads Herdr's `PluginInvocationContext` JSON, preferring `workspace_cwd` and falling back to `focused_pane_cwd`. It resolves the agent ID from `FORSETI_AGENT_ID`, falling back to `focused_pane_agent`, and inserts or replaces only `mcpServers["forseti-<agent_id>"]` in `<cwd>/.mcp.json`. Unrelated servers and fields are preserved. If the file is malformed JSON or `mcpServers` is not an object, the action fails without modifying the file.

Restart the Herdr agent after writing the config so it reloads `.mcp.json`. Agents that do not read `.mcp.json` must import the equivalent `forseti-mcp --database <PATH> --run-id <UUID> --agent-id <ID>` command in their own MCP settings.
