// SPDX-License-Identifier: MPL-2.0

import { createRequire } from "node:module";
import { parentPort } from "node:worker_threads";

const require = createRequire(import.meta.url);
const runtime = require("./node.cjs");
const { handleWorkerRequest } = require("./d2-api.cjs");

parentPort.on("message", async ({ id, type, data, serializedTarget }) => {
  try {
    const result = await handleWorkerRequest(runtime, type, data, serializedTarget);
    parentPort.postMessage({ id, type: "result", data: result });
  } catch (error) {
    parentPort.postMessage({ id, type: "error", error: error?.message || String(error) });
  }
});

parentPort.postMessage({ type: "ready" });
