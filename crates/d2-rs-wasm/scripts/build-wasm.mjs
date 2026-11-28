// SPDX-License-Identifier: MPL-2.0

import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { brotliCompressSync, constants as zlib } from "node:zlib";

const crateDir = resolve(fileURLToPath(new URL("..", import.meta.url)));
const workspaceDir = resolve(crateDir, "../..");
const wasmPath = resolve(workspaceDir, "target/wasm32-unknown-unknown/release/d2_rs_wasm.wasm");
const webOutputDir = resolve(crateDir, "pkg/web");
const nodeOutputDir = resolve(crateDir, "pkg/node");

function run(command, args) {
  const result = spawnSync(command, args, {
    cwd: workspaceDir,
    stdio: "inherit",
    env: process.env,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

run("cargo", ["build", "--locked", "--release", "--target", "wasm32-unknown-unknown", "-p", "d2-rs-wasm"]);
// Start from empty output directories so files from an older build (such as
// wasm-bindgen snippets) never reach the published package.
rmSync(webOutputDir, { recursive: true, force: true });
rmSync(nodeOutputDir, { recursive: true, force: true });
mkdirSync(webOutputDir, { recursive: true });
mkdirSync(nodeOutputDir, { recursive: true });
run("wasm-bindgen", [wasmPath, "--target", "web", "--typescript", "--out-dir", webOutputDir]);
run("wasm-bindgen", [wasmPath, "--target", "nodejs", "--typescript", "--out-dir", nodeOutputDir]);
// The nodejs target is CommonJS. Keep the package itself ESM while giving
// Node's conditional export an extension that follows its module rules.
renameSync(resolve(nodeOutputDir, "d2_rs_wasm.js"), resolve(nodeOutputDir, "d2_rs_wasm.cjs"));
renameSync(resolve(nodeOutputDir, "d2_rs_wasm.d.ts"), resolve(nodeOutputDir, "d2_rs_wasm.d.cts"));

// Browser modules cannot import the CommonJS facade directly. Emit an ESM
// adapter from that single source of truth so Node and browser callers share
// the same D2 lifecycle and response projection.
const facadeSource = readFileSync(resolve(crateDir, "src/d2-api.cjs"), "utf8");
const commonJsExport = "module.exports = { D2, handleWorkerRequest };\n";
if (!facadeSource.endsWith(commonJsExport)) {
  throw new Error("d2-api.cjs must end with the expected CommonJS export before generating the browser adapter");
}
writeFileSync(
  resolve(webOutputDir, "d2_api.js"),
  `${facadeSource.slice(0, -commonJsExport.length)}export { D2, handleWorkerRequest };\nexport default { D2 };\n`,
);

// Preserve Go's argument-count/type boundary before wasm-bindgen's typed
// string glue. Passing a JS number directly to that glue can otherwise trap.
const stringArgumentMethods = ["getParentID", "getObjOrder", "getELKGraph", "encode", "decode"];
const adapter = readFileSync(resolve(crateDir, "src/go-js-string-args.cjs"), "utf8");
const adapterExport = "module.exports = { wrapGoStringArgument };\n";
if (!adapter.endsWith(adapterExport)) throw new Error("Unexpected Go string adapter export");
writeFileSync(resolve(webOutputDir, "go_js_string_args.js"),
  `${adapter.slice(0, -adapterExport.length)}export { wrapGoStringArgument };\n`);
const webBindings = resolve(webOutputDir, "d2_rs_wasm.js");
let webSource = readFileSync(webBindings, "utf8");
for (const name of stringArgumentMethods) {
  const declaration = `export function ${name}(`;
  if (webSource.split(declaration).length !== 2) throw new Error(`Missing unique binding ${name}`);
  webSource = webSource.replace(declaration, `function go_string_${name}(`);
  webSource += `\nexport const ${name} = wrapGoStringArgument(go_string_${name});\n`;
}
writeFileSync(webBindings, `import { wrapGoStringArgument } from "./go_js_string_args.js";\n${webSource}`);
const nodeBindings = resolve(nodeOutputDir, "d2_rs_wasm.cjs");
let nodeSource = readFileSync(nodeBindings, "utf8");
// Both wasm-bindgen targets currently produce the same module. Check that
// contract before sharing the browser payload with Node, and reject a future
// generator change rather than publishing an incompatible loader.
const payloadName = "d2_rs_wasm_bg.wasm";
const payload = readFileSync(resolve(webOutputDir, payloadName));
if (!readFileSync(resolve(nodeOutputDir, payloadName)).equals(payload)) {
  throw new Error("Node and browser WASM payloads differ");
}
const embeddedPayload = resolve(webOutputDir, "d2_wasm_payload.js");
if (process.argv.includes("--embed-browser-wasm")) {
  const compressed = brotliCompressSync(payload, {
    params: {
      [zlib.BROTLI_PARAM_QUALITY]: 9,
      [zlib.BROTLI_PARAM_NPOSTFIX]: 1,
      [zlib.BROTLI_PARAM_NDIRECT]: 12,
    },
  });
  const decoder = readFileSync(resolve(crateDir, "scripts/vendor/brotli-decode.js"), "utf8");
  writeFileSync(embeddedPayload, `${decoder}\nexport default "${compressed.toString("base64")}";\n`);
} else {
  writeFileSync(embeddedPayload, "export default null;\nexport const BrotliDecode = undefined;\n");
}
const nodeLoader = 'const wasmPath = `${__dirname}/d2_rs_wasm_bg.wasm`;\n' +
  "const wasmBytes = require('fs').readFileSync(wasmPath);\n" +
  "const wasmModule = new WebAssembly.Module(wasmBytes);";
if (nodeSource.split(nodeLoader).length !== 2) throw new Error("Unexpected Node WASM loader");
nodeSource = nodeSource.replace(nodeLoader, 'const wasmModule = require("./d2_wasm_module.cjs");');
writeFileSync(resolve(nodeOutputDir, "d2_wasm_module.cjs"),
  '// Generated by build-wasm.mjs. Worker heaps share the compiled module.\n' +
  'const path = require("node:path");\n' +
  'const { workerData } = require("node:worker_threads");\n' +
  'module.exports = workerData?.d2WasmModule instanceof WebAssembly.Module\n' +
  '  ? workerData.d2WasmModule\n' +
  '  : new WebAssembly.Module(require("node:fs").readFileSync(path.join(__dirname, "../web/d2_rs_wasm_bg.wasm")));\n');
rmSync(resolve(nodeOutputDir, payloadName));
rmSync(resolve(nodeOutputDir, `${payloadName}.d.ts`));
writeFileSync(nodeBindings, `${nodeSource}\n` +
  `const { wrapGoStringArgument } = require("../../src/go-js-string-args.cjs");\n` +
  stringArgumentMethods.map(name => `module.exports.${name} = wrapGoStringArgument(module.exports.${name});`).join("\n") + "\n");

// A fresh binding closure per instance keeps token classes, finalizers,
// memory views and wasm-bindgen's heap independent across trap recovery.
// Retain the original generated modules for the explicit ./raw export.
let factorySource = readFileSync(webBindings, "utf8");
const imports = [];
const exports = [];
factorySource = factorySource.replace(/^import .+;$/gm, line => {
  imports.push(line);
  return "";
}).replace(/^export (class|function|const) (\w+)/gm, (_, kind, name) => {
  exports.push(name);
  return `${kind} ${name}`;
});
const initExport = "export { initSync, __wbg_init as default };";
if (!factorySource.includes(initExport)) throw new Error("Missing WASM initialization exports");
factorySource = factorySource.replace(initExport, "");
if (/^\s*(export|import)\b/m.test(factorySource)) throw new Error("Unrecognized WASM binding syntax");
writeFileSync(resolve(webOutputDir, "d2_runtime.js"),
  `${imports.join("\n")}\nexport function createRuntime() {\n${factorySource}\n` +
  `return { ${exports.join(", ")}, initSync, default: __wbg_init };\n}\n`);
writeFileSync(resolve(nodeOutputDir, "d2_runtime.cjs"),
  `module.exports = function createRuntime() {\nconst module = { exports: {} };\nconst exports = module.exports;\n` +
  `${readFileSync(nodeBindings, "utf8")}\nreturn module.exports;\n};\n`);
const recoverySource = readFileSync(resolve(crateDir, "src/recover-runtime.cjs"), "utf8");
const recoveryExport = "module.exports = { recoverRuntime };\n";
if (!recoverySource.endsWith(recoveryExport)) throw new Error("Unexpected runtime recovery export");
writeFileSync(resolve(webOutputDir, "recover_runtime.js"),
  `${recoverySource.slice(0, -recoveryExport.length)}export { recoverRuntime };\n`);
