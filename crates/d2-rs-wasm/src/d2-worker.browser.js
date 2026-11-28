// SPDX-License-Identifier: MPL-2.0

import { init } from "./index.js";
import { handleWorkerRequest } from "../pkg/web/d2_api.js";

function decodeBase64(encoded) {
  if (typeof Uint8Array.fromBase64 === "function") return Uint8Array.fromBase64(encoded);
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < bytes.length; index++) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

async function loadModule() {
  const { default: payload, BrotliDecode } = await import("../pkg/web/d2_wasm_payload.js");
  if (payload === null) throw new Error("Build with --embed-browser-wasm to use an embedded worker");
  return WebAssembly.compile(BrotliDecode(decodeBase64(payload)));
}

try {
  if (new URL(import.meta.url).searchParams.has("embedded")) {
    // Keep a compiled module for re-instantiation after a WASM trap.
    await init(loadModule());
  } else {
    await init();
  }
  self.onmessage = async ({ data: { id, type, data, serializedTarget } }) => {
    try {
      const result = await handleWorkerRequest(await init(), type, data, serializedTarget);
      self.postMessage({ id, type: "result", data: result });
    } catch (error) {
      self.postMessage({ id, type: "error", error: error?.message || String(error) });
    }
  };
  self.postMessage({ type: "ready" });
} catch (error) {
  self.postMessage({ type: "error", error: error?.message || String(error) });
}
