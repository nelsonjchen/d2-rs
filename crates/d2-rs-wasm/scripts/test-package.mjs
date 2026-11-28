// SPDX-License-Identifier: MPL-2.0
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { runInNewContext } from "node:vm";

// Exercise package self-references in a fresh process, so the export map and
// module cache follow the same rules as an installed package.
const require = createRequire(import.meta.url);
const fs = require("node:fs");
const originalRead = fs.readFileSync;
const OriginalModule = WebAssembly.Module;
let reads = 0;
let compilations = 0;
fs.readFileSync = function (path, ...args) {
  if (String(path).endsWith(".wasm")) reads++;
  return originalRead.call(this, path, ...args);
};
WebAssembly.Module = class extends OriginalModule {
  constructor(...args) {
    super(...args);
    compilations++;
  }
};
try {
  const cjs = require("@d2-rs/wasm");
  const esm = await import("@d2-rs/wasm");
  const raw = require("@d2-rs/wasm/raw");
  const rawEsm = await import("@d2-rs/wasm/raw");
  assert.equal(esm.default, cjs);
  assert.equal(rawEsm.default, raw);
  assert.equal(esm.D2, undefined, "Node ESM uses the documented default import");
  assert.equal(cjs.WasmCancellationToken, raw.WasmCancellationToken);
  assert.equal(cjs.version(), "v0.10.0");
  assert.equal(cjs.jsVersion(), "HEAD");
  assert.equal(await cjs.load(), cjs);
  assert.equal(await cjs.raw(), cjs);
  assert.ok(JSON.parse(raw.getObjOrder("a -> b")).data);
  assert.ok(JSON.parse(cjs.getObjOrder("a -> b")).data);

  // Replacement instances retain their own bindings and allocator, but can
  // reuse the compiled module. A stale token must never reach a new heap.
  const createRuntime = require("../pkg/node/d2_runtime.cjs");
  const replacement = createRuntime();
  const next = createRuntime();
  assert.notEqual(replacement.WasmCancellationToken, raw.WasmCancellationToken);
  assert.notEqual(replacement.WasmCancellationToken, next.WasmCancellationToken);
  assert.equal(replacement.version(), raw.version());
  assert.equal(next.version(), raw.version());
  assert.equal(reads, 1, "one payload read for raw, facade and replacement instances");
  assert.equal(compilations, 1, "one compilation per Node isolate");

  const d2 = new cjs.D2();
  const fresh = new esm.default.D2();
  try {
    assert.deepEqual(await Promise.all([d2.version(), fresh.version()]), ["v0.10.0", "v0.10.0"]);
    assert.equal(await d2.format("x:   hello"), "x: hello\n");
    await assert.rejects(d2.format(1), { message: "format expects a D2 source string" });
    await assert.rejects(d2.renderSVG("x", { ascii: true }), { message: "renderSVG does not support ASCII output" });
    await assert.rejects(d2.compile("x", { animateInterval: -1 }), /animateInterval must be non-negative/);
    // d2lib.compileBoard applies the light theme before consulting the layout resolver.
    const unknownTheme = { message: "theme 123456 not found" };
    await assert.rejects(d2.compile("", { themeID: 123456 }), unknownTheme);
    await assert.rejects(d2.compile("x", { themeID: 123456, layout: "unknown" }), unknownTheme);
    await assert.rejects(d2.renderSVG("x", { themeID: 123456 }), unknownTheme);
    assert.equal((await d2.compile("x", { darkThemeID: 123456 })).renderOptions.darkThemeID, 123456);

    // d2wasm.render parses the wildcard prefix before validating the animation interval.
    const emptyWildcard = { message: "target '' not recognized" };
    await assert.rejects(d2.renderSVG("x", { target: ".*" }), emptyWildcard);
    const root = (await d2.compile("x")).diagram;
    await assert.rejects(d2.render(root, { target: ".*", animateInterval: 100 }), emptyWildcard);
    assert.ok((await d2.render(root, { target: "" })).includes("<svg"));
    assert.ok((await d2.render(root, { target: "*", animateInterval: 100 })).includes("<svg"));

    // Saved d2target.Config fields use encoding/json field folding and types.
    const savedConfig = { ...root, config: { SCALE: 2 }, CONFIG: { AnimateInterval: 100 } };
    const outerSVG = svg => svg.match(/<svg\b[^>]*>/)?.[0] ?? "";
    const animated = await d2.render(savedConfig);
    assert.match(animated, /animation: d2Transition-\S+ 100ms/);
    assert.match(outerSVG(animated), /\swidth="[^"]+"/);
    const still = await d2.render(savedConfig, { animateInterval: 0, scale: -1 });
    assert.ok(!still.includes("animation: d2Transition-"));
    assert.doesNotMatch(outerSVG(still), /\swidth="[^"]+"/);
    await assert.rejects(
      d2.render({ ...root, config: { ANIMATEINTERVAL: -1 } }, { target: "*" }),
      /animateInterval must be non-negative/,
    );
    for (const config of [
      { animateInterval: "100" }, { animateDuration: "100" }, { forceAppendix: 1 }, { scale: "2" },
    ]) {
      await assert.rejects(d2.render({ ...root, config }, { animateInterval: 0, scale: 2 }), {
        message: "invalid JSON input",
      });
    }
    const tooltip = (await d2.compile("x: {tooltip: x appendix}")).diagram;
    const appendixConfig = { ...tooltip, config: { ForceAppendix: true } };
    assert.ok((await d2.render(appendixConfig)).includes('class="appendix"'));
    assert.ok(!(await d2.render(appendixConfig, { forceAppendix: false })).includes('class="appendix"'));

    // d2wasm.Compile resolves render defaults and keeps authored config on the root.
    const configured = `vars: { d2-config: { animate-interval: 100ms; animate-duration: 101ms; scale: 2; force-appendix: true } }
x: {tooltip: x appendix}
layers: {details: { y } }`;
    const authoredOptions = { animateInterval: 100, scale: 2, forceAppendix: true };
    const fromSource = await d2.compile(configured);
    for (const [key, value] of Object.entries(authoredOptions)) {
      assert.equal(fromSource.renderOptions[key], value);
      assert.equal(fromSource.diagram.config[key], value);
    }
    assert.equal(fromSource.diagram.config.animateDuration, 101);
    assert.equal(Object.hasOwn(fromSource.diagram.layers[0], "config"), false);
    const disabled = await d2.compile(configured, {
      animateInterval: 0, animateDuration: 0, scale: -1, forceAppendix: false,
    });
    assert.deepEqual(disabled.diagram.config, { ...fromSource.diagram.config, animateDuration: 0 });
    assert.equal(disabled.renderOptions.animateInterval, 0);
    assert.equal(disabled.renderOptions.scale, -1);
    assert.equal(disabled.renderOptions.forceAppendix, false);
    assert.equal(Object.hasOwn(disabled.renderOptions, "animateDuration"), false);

    const configuredSVG = await d2.renderSVG(configured, { target: "*" });
    assert.equal((configuredSVG.match(/animation: d2Transition-\S+ 200ms steps\(1,end\) infinite/g) ?? []).length, 2);
    assert.match(outerSVG(configuredSVG), /\swidth="[^"]+"/);
    assert.ok(configuredSVG.includes('class="appendix"'));
    assert.equal(await d2.render(JSON.parse(JSON.stringify(fromSource.diagram)), { target: "*" }), configuredSVG);
    await assert.rejects(d2.renderSVG(configured, { target: "*", animateInterval: 0 }), {
      message: "target '*' only supported for animated SVGs",
    });

    // Source-rendering keeps the SDK's JS number conversion for authored padding.
    const largePad = "vars: {d2-config: {pad: 9007199254740993}}\na";
    const largePadTarget = await d2.compile(largePad);
    assert.equal(
      await d2.renderSVG(largePad),
      await d2.render(largePadTarget.diagram, largePadTarget.renderOptions),
    );

    const input = {
      fs: { "main.d2": "a; layers: {details: {a}}" },
      inputPath: "main.d2",
      options: { noXMLTag: true, themeOverrides: { B1: "#123456" }, isometric: "ignored" },
    };
    const compiled = await d2.compile(input);
    assert.equal(compiled.renderOptions.themeOverrides.b1, "#123456");
    assert.equal(Object.hasOwn(compiled.renderOptions, "isometric"), false);
    const svg = await d2.render(compiled.diagram, compiled.renderOptions);
    assert.ok(svg.startsWith("<svg") && svg.includes("#123456"));
    assert.equal(await d2.renderSVG(input), svg);

    const ttf = originalRead(new URL("../../d2-rs-text/assets/SourceCodePro-Regular.ttf", import.meta.url));
    const storage = new Uint8Array(ttf.length + 2);
    storage.set(ttf, 1);
    const font = storage.subarray(1, 1 + ttf.length);
    const source = "hello world; layers: {details: {hello world}}";
    const first = await d2.compile(source, { fontRegular: font, fontBold: font, fontSemibold: font });
    assert.equal(first.diagram.fontFamily, "custom");
    const before = await d2.render(first.diagram);
    // The D2.js worker accepts Uint8Array views from another realm and sends
    // only the bytes in the view, as it does for a local typed array.
    const foreignFont = runInNewContext("new Uint8Array(buffer, offset, length)", {
      buffer: font.buffer, offset: font.byteOffset, length: font.byteLength,
    });
    const foreignOptions = { fontRegular: foreignFont, fontBold: font, fontSemibold: font };
    assert.deepEqual(await d2.compile(source, foreignOptions), first);
    assert.equal(await d2.renderSVG(source, foreignOptions), before);
    const details = first.diagram.layers[0];
    const beforeLayer = await d2.render(details);
    const saved = JSON.stringify(first.diagram);
    assert.equal((saved.match(/"customFonts"/g) ?? []).length, 1);
    const second = await d2.compile(source, { fontItalic: font });
    assert.notEqual(await d2.render(second.diagram), before);
    assert.equal(await d2.render(first.diagram), before);
    assert.equal(await fresh.render(details), beforeLayer);
    assert.equal(await fresh.render(JSON.parse(saved)), before);

    // d2wasm.Render installs the custom family from a present snapshot,
    // using bundled faces for every missing or null style.
    const { customFonts, ...target } = first.diagram;
    const fallback = { ...target, customFonts: {} };
    const fallbackSvg = await d2.render(fallback);
    assert.notEqual(fallbackSvg, before);
    assert.equal(await d2.render({ ...target, customFonts: null }), fallbackSvg);
    assert.equal(await d2.render(first.diagram), before);
    assert.equal(await d2.render({ ...target, customFonts: { Bold: null } }), fallbackSvg);

    const rawTarget = JSON.stringify(target).slice(0, -1);
    const renderSnapshot = fields => JSON.parse(raw.render_d2_target_response_json(
      `${rawTarget},${fields}}`, "{}",
    ));
    const svgData = svg => Buffer.from(svg).toString("base64");
    assert.equal(renderSnapshot('"customFonts":{}').data, svgData(fallbackSvg));
    assert.equal(renderSnapshot(
      `"customFonts":{"regular":${JSON.stringify(customFonts.regular)}},"` +
      `CUSTOMFONTS":${JSON.stringify({ bold: customFonts.bold, semibold: customFonts.semibold })}`,
    ).data, svgData(before));
    assert.deepEqual(renderSnapshot(
      '"customFonts":{"regular":true,"Regular":null},"CUSTOMFONTS":null',
    ).error, { message: "invalid JSON input", code: 400 });
  } finally {
    await Promise.all([d2.dispose(), fresh.dispose()]);
  }
} finally {
  fs.readFileSync = originalRead;
  WebAssembly.Module = OriginalModule;
}

const pkg = fileURLToPath(new URL("../pkg/", import.meta.url));
const payloads = readdirSync(pkg, { recursive: true }).filter(path => path.endsWith(".wasm"));
assert.deepEqual(payloads, ["web/d2_rs_wasm_bg.wasm"], "publish one shared WASM payload");
console.log("Node CJS/ESM/raw exports share one payload read and compilation; replacement heaps stay isolated");
