import { Plugin } from "@opencode/plugin";

export function readForsetiSession(env) {
  const database = env.FORSETI_DATABASE?.trim();
  const runId = env.FORSETI_RUN_ID?.trim();
  const agentId = env.FORSETI_AGENT_ID?.trim();
  if (!database || !runId || !agentId) {
    return null;
  }
  return { database, runId, agentId };
}

export default Plugin.define({
  id: "forseti",
  async setup(ctx) {
    const session = readForsetiSession(process.env);
    if (!session) {
      console.warn("Forseti MCP disabled: set FORSETI_DATABASE, FORSETI_RUN_ID, and FORSETI_AGENT_ID");
      return;
    }
    await ctx.mcp.transform((editor) => {
      editor.set("forseti", {
        type: "local",
        command: ["forseti-mcp", "--database", session.database, "--run-id", session.runId, "--agent-id", session.agentId],
        codemode: false,
      });
    });
  },
});
