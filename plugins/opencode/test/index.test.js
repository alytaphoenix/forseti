import assert from "node:assert/strict";
import test from "node:test";

import plugin from "../index.js";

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

function fakeContext() {
  const registrations = new Map();
  let transforms = 0;
  const editor = {
    set(name, config) {
      registrations.set(name, config);
    },
  };
  return {
    registrations,
    get transforms() {
      return transforms;
    },
    ctx: {
      mcp: {
        async transform(callback) {
          transforms += 1;
          await callback(editor);
        },
      },
    },
  };
}

test("registers the exact local Forseti MCP server", async () => {
  const saved = snapshotEnv();
  try {
    process.env.FORSETI_DATABASE = "/tmp/forseti.redb";
    process.env.FORSETI_RUN_ID = "00000000-0000-0000-0000-000000000001";
    process.env.FORSETI_AGENT_ID = "orchestrator";
    const fake = fakeContext();
    await plugin.setup(fake.ctx);
    assert.equal(fake.transforms, 1);
    assert.equal(fake.registrations.size, 1);
    assert.deepEqual(fake.registrations.get("forseti"), {
      type: "local",
      command: [
        "forseti-mcp",
        "--database",
        "/tmp/forseti.redb",
        "--run-id",
        "00000000-0000-0000-0000-000000000001",
        "--agent-id",
        "orchestrator",
      ],
      codemode: false,
    });
  } finally {
    restoreEnv(saved);
  }
});

test("does not register a partial session when a value is missing", async () => {
  const saved = snapshotEnv();
  const originalWarn = console.warn;
  const warnings = [];
  console.warn = (...args) => warnings.push(args.join(" "));
  try {
    process.env.FORSETI_DATABASE = "/tmp/forseti.redb";
    delete process.env.FORSETI_RUN_ID;
    process.env.FORSETI_AGENT_ID = "orchestrator";
    const fake = fakeContext();
    await plugin.setup(fake.ctx);
    assert.equal(fake.transforms, 0);
    assert.equal(fake.registrations.size, 0);
    assert.deepEqual(warnings, [
      "Forseti MCP disabled: set FORSETI_DATABASE, FORSETI_RUN_ID, and FORSETI_AGENT_ID",
    ]);
  } finally {
    console.warn = originalWarn;
    restoreEnv(saved);
  }
});
