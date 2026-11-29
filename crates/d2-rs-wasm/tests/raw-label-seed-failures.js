// SPDX-License-Identifier: MPL-2.0
import assert from "node:assert/strict";
import { readOracleFixture } from "../scripts/oracle-fixture.mjs";

function checkLayout(runtime, graph, options, name) {
  const result = JSON.parse(runtime.layoutD2Json(JSON.stringify(graph), options));
  assert.equal(result.objects.length, graph.objects.length, name);
  assert.ok(result.objects.every(object => object.box.TopLeft && Number.isFinite(object.box.TopLeft.x) && Number.isFinite(object.box.TopLeft.y)), name);
  assert.equal(result.edges.length, graph.edges.length, name);
  assert.ok(result.edges.every(edge => Array.isArray(edge.route) && edge.route.length >= 2), name);
}

export function checkRawLabelSeedFailures(runtime) {
  const { cases } = readOracleFixture("tala-raw-label-seed-failures-source-v090");
  assert.equal(cases.length, 12);
  for (const item of cases) {
    const options = JSON.stringify({ seeds: item.seeds, max_concurrency: item.concurrency });
    if (item.error === "") {
      checkLayout(runtime, item.graph, options, item.name);
    } else {
      assert.throws(() => runtime.layoutD2Json(JSON.stringify(item.graph), options), error => {
        assert.ok(!(error instanceof WebAssembly.RuntimeError), item.name);
        assert.equal(String(error), `D2 layout failed: ${item.error}`, item.name);
        return true;
      }, item.name);
    }
    // The same WASM instance must also lay out the version without edge labels.
    const healthy = structuredClone(item.graph);
    for (const edge of healthy.edges) if (edge.attributes) delete edge.attributes.label;
    checkLayout(runtime, healthy, options, item.name);
  }
}
