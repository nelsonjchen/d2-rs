#!/usr/bin/env python3
"""Build pinned upstream d2js as a Node ESM package for fixtures or differential replay.

Mirrors the Node-ESM half of upstream ``d2js/js/build.js`` without Bun:
``index.js`` and ``worker.node.js`` are copied byte-exact, ``platform.node.js``
gets the same module-directory banner build.js prepends, ``d2.wasm`` is
``GOOS=js GOARCH=wasm go build`` with the pinned release stamp.
The WASM binary and the toolchain's own ``wasm_exec.js`` live in a sibling
``wasm`` directory, as they do in the upstream package. Consumers import
``$D2RS_FIXTURES_DIR/tools/d2js-node/package/index.js`` (see
``tools/d2js-capture/d2js.mjs``). Use ``--differential`` to build from the
clean checkout with VCS metadata for ``wasm-differential-scoreboard.mjs``.
"""
from __future__ import annotations

import argparse
from collections.abc import Callable
import json
import os
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture_recipe  # noqa: E402
from references import REPORTS, VERSION_LDFLAGS, release_go_env, verify_source  # noqa: E402

PREFIX = "tools/d2js-node/package/"
WASM_PREFIX = "tools/d2js-node/wasm/"
BANNER = ('import {fileURLToPath} from "node:url";\n'
          'import {dirname} from "node:path";\n'
          'const __D2_NODE_MODULE_DIR__=dirname(fileURLToPath(import.meta.url));\n')


def build_package(upstream: Path, env: dict[str, str], package_path: Callable[[str], Path],
                  wasm_path: Callable[[str], Path], *, build_vcs: bool) -> None:
    src = upstream / "d2js/js/src"
    for name in ("index.js", "compile-request.js", "init-wasm.js"):
        package_path(name).write_bytes((src / name).read_bytes())
    package_path("worker.js").write_bytes((src / "worker.node.js").read_bytes())
    package_path("platform.js").write_bytes(BANNER.encode() + (src / "platform.node.js").read_bytes())
    package_path("package.json").write_text(json.dumps({"type": "module"}) + "\n")
    goroot = subprocess.check_output(["go", "env", "GOROOT"], cwd=upstream, env=env, text=True).strip()
    wasm_path("wasm_exec.js").write_bytes((Path(goroot) / "lib/wasm/wasm_exec.js").read_bytes())
    js_version = json.loads((upstream / "d2js/js/package.json").read_text())["version"]
    ldflags = f"-s -w {VERSION_LDFLAGS} -X github.com/d2lang/d2/d2js/d2wasm.jsVersion={js_version}"
    flags = ["-mod=readonly", "-pgo=off", "-trimpath", "-ldflags", ldflags]
    if build_vcs:
        flags.append("-buildvcs=true")
    subprocess.run(["go", "build", *flags, "-o", str(wasm_path("d2.wasm")), "./d2js"],
                   cwd=upstream, env=dict(env, GOOS="js", GOARCH="wasm"), check=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--differential", action="store_true", help="build the clean Go package for the WASM differential scoreboard")
    args = parser.parse_args()
    if args.differential:
        upstream = verify_source()
        base = REPORTS / "wasm-differential"
        package = base / "go-package"
        wasm = base / "wasm"
        package.mkdir(parents=True, exist_ok=True)
        wasm.mkdir(parents=True, exist_ok=True)
        build_package(upstream, release_go_env(), package.joinpath, wasm.joinpath, build_vcs=True)
        verify_source()
        print(package / "index.js")
        return
    build_package(Path(os.environ["D2RS_UPSTREAM"]), fixture_recipe.go_env(),
                  lambda name: fixture_recipe.output(PREFIX + name),
                  lambda name: fixture_recipe.output(WASM_PREFIX + name), build_vcs=False)


if __name__ == "__main__":
    main()
