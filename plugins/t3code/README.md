# T3 Code

This is the supported T3 Code integration package for Forseti. T3's documented integration is MCP settings, not a native T3 plugin manifest.

## Install

1. In T3 Code, open **Settings → Tools** and import [`mcp.json`](./mcp.json) into the MCP settings.
2. In Forseti **Activity**, select the run and copy the three values from the displayed `forseti-mcp` command: the database path, run UUID, and agent ID.
3. Provide them as `FORSETI_DATABASE`, `FORSETI_RUN_ID`, and `FORSETI_AGENT_ID`, or replace the `${...}` placeholders in the imported entry with the literal values.
4. Start a new T3 agent session after changing any value. Existing sessions keep their previous MCP configuration.

T3 expands `${NAME}` in this settings file. If any referenced variable is unset, T3 leaves that server out of the session.

## Multiple agents

Add a second server entry with a distinct name and agent ID. For example:

```json
{
  "mcpServers": {
    "forseti": {
      "command": "forseti-mcp",
      "args": ["--database", "${FORSETI_DATABASE}", "--run-id", "${FORSETI_RUN_ID}", "--agent-id", "${FORSETI_AGENT_ID}"]
    },
    "forseti-researcher": {
      "command": "forseti-mcp",
      "args": ["--database", "${FORSETI_DATABASE}", "--run-id", "${FORSETI_RUN_ID}", "--agent-id", "${FORSETI_AGENT_ID_RESEARCHER}"]
    }
  }
}
```

`--agent-id` may be a literal agent ID such as `"researcher"` or a distinct variable such as `${FORSETI_AGENT_ID_RESEARCHER}`. Each agent ID must match the Forseti coordinator or worker declaration it represents.
