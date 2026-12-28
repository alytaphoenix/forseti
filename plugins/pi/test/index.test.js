import assert from "node:assert/strict";
import test from "node:test";

import forsetiExtension from "../index.js";

const ENV_KEYS = ["FORSETI_DATABASE", "FORSETI_RUN_ID", "FORSETI_AGENT_ID"];

function snapshotEnv() {
  return Object.fromEntries(ENV_KEYS.map((key) => [key, process.env[key]]));
}

function restoreEnv(snapshot) {
  for (const key of ENV_KEYS) {
    if (snapshot[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = snapshot[key];
    }
  }
}

function fakePi() {
  const commands = new Map();
  const servers = [];
  return {
    commands,
    servers,
    registerCommand(name, options) {
      commands.set(name, options);
    },
    registerMcpServer(name, config) {
      servers.push({ name, config });
    },
  };
}

test("registers direct Forseti MCP server and reports info status", async () => {
  const saved = snapshotEnv();
  try {
    process.env.FORSETI_DATABASE = "/tmp/forseti.redb";
    process.env.FORSETI_RUN_ID = "00000000-0000-0000-0000-000000000001";
    process.env.FORSETI_AGENT_ID = "orchestrator";
    const pi = fakePi();
    forsetiExtension(pi);
    assert.deepEqual(pi.servers, [
      {
        name: "forseti",
        config: {
          command: "forseti-mcp",
          args: [
            "--database",
            "/tmp/forseti.redb",
            "--run-id",
            "00000000-0000-0000-0000-000000000001",
            "--agent-id",
            "orchestrator",
          ],
          exposure: "direct",
          description: "Forseti orchestrator tasks and brokered tools",
        },
      },
    ]);
    const command = pi.commands.get("forseti");
    assert.ok(command);
    const notifications = [];
    await command.handler("", {
      ui: {
        notify(message, level) {
          notifications.push({ message, level });
        },
      },
    });
    assert.deepEqual(notifications, [
      { message: "Forseti MCP registered for orchestrator", level: "info" },
    ]);
  } finally {
    restoreEnv(saved);
  }
});

test("registers only the status command when configuration is incomplete", async () => {
  const saved = snapshotEnv();
  try {
    process.env.FORSETI_DATABASE = "/tmp/forseti.redb";
    process.env.FORSETI_RUN_ID = "00000000-0000-0000-0000-000000000001";
    delete process.env.FORSETI_AGENT_ID;
    const pi = fakePi();
    forsetiExtension(pi);
    assert.deepEqual(pi.servers, []);
    const command = pi.commands.get("forseti");
    assert.ok(command);
    const notifications = [];
    await command.handler("", {
      ui: {
        notify(message, level) {
          notifications.push({ message, level });
        },
      },
    });
    assert.deepEqual(notifications, [
      {
        message:
          "Forseti MCP is not configured; set FORSETI_DATABASE, FORSETI_RUN_ID, and FORSETI_AGENT_ID",
        level: "warning",
      },
    ]);
  } finally {
    restoreEnv(saved);
  }
});
