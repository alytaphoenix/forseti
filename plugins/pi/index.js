export function readForsetiSession(env) {
  const database = env.FORSETI_DATABASE?.trim();
  const runId = env.FORSETI_RUN_ID?.trim();
  const agentId = env.FORSETI_AGENT_ID?.trim();
  if (!database || !runId || !agentId) {
    return null;
  }
  return { database, runId, agentId };
}

export default function forsetiExtension(pi) {
  pi.registerCommand("forseti", {
    description: "Show Forseti MCP configuration status",
    handler: async (_args, ctx) => {
      const session = readForsetiSession(process.env);
      if (session) {
        ctx.ui.notify(`Forseti MCP registered for ${session.agentId}`, "info");
      } else {
        ctx.ui.notify(
          "Forseti MCP is not configured; set FORSETI_DATABASE, FORSETI_RUN_ID, and FORSETI_AGENT_ID",
          "warning",
        );
      }
    },
  });

  const session = readForsetiSession(process.env);
  if (!session) {
    return;
  }
  pi.registerMcpServer("forseti", {
    command: "forseti-mcp",
    args: ["--database", session.database, "--run-id", session.runId, "--agent-id", session.agentId],
    exposure: "direct",
    description: "Forseti orchestrator tasks and brokered tools",
  });
}
