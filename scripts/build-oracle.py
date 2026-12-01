#!/usr/bin/env python3
"""Build the development oracle against the verified pristine local checkout."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
from references import (
    ROOT, REFERENCE, MANIFEST, GO_ORACLE, TRACE_CHECKOUT, RELEASE_BUILD_FLAGS,
    oracle_provenance_path, release_go_env, verify_source,
)

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--trace", action="store_true", help="use the separate instrumented worktree")
parser.add_argument("--cli", action="store_true", help="build the tagged CLI, with the manifest patch series if --trace is also set")
parser.add_argument("--output", type=Path, help="override the default binary path")
args = parser.parse_args()
source = verify_source()
environment = release_go_env()
if args.trace:
    trace = TRACE_CHECKOUT
    revision = subprocess.check_output(["git", "-C", str(trace), "rev-parse", "HEAD"], text=True).strip()
    if revision != MANIFEST["d2"]["commit"]:
        raise RuntimeError("Trace worktree revision mismatch")
    patches = MANIFEST["d2"]["trace_patches"] if args.cli else ["tools/patches/d2-v090-stage-trace.patch"]
    expected = b"".join((ROOT / patch).read_bytes() for patch in patches)
    # Compare both tracked modifications and new files against the patch.  A
    # new trace helper is untracked in this worktree by design, so relying on
    # `git diff --name-only` alone would reject the exact patch.
    tracked_paths = subprocess.check_output(
        ["git", "-C", str(trace), "diff", "HEAD", "--name-only"], text=True
    ).splitlines()
    untracked_paths = subprocess.check_output(
        ["git", "-C", str(trace), "ls-files", "--others", "--exclude-standard"],
        text=True,
    ).splitlines()
    patch_paths = sorted(
        {
            line.split(" b/", 1)[1]
            for line in expected.decode().splitlines()
            if line.startswith("diff --git a/") and " b/" in line
        }
    )
    paths = sorted(set(tracked_paths) | set(untracked_paths))
    if paths != patch_paths:
        raise RuntimeError("Unexpected instrumented files")
    # Materialize the intended patch in a disposable index, never the working
    # index. Comparing complete bytes also catches unrelated edits in this file.
    with tempfile.TemporaryDirectory() as scratch:
        index_env = {**os.environ, "GIT_INDEX_FILE": str(Path(scratch) / "index")}
        subprocess.run(["git", "-C", str(trace), "read-tree", "HEAD"], env=index_env, check=True)
        subprocess.run(["git", "-C", str(trace), "apply", "--cached", "-"], input=expected, env=index_env, check=True)
        for path in paths:
            intended = subprocess.check_output(["git", "-C", str(trace), "show", ":" + path], env=index_env)
            if intended != (trace / path).read_bytes():
                raise RuntimeError("Trace source contains edits outside the pinned patch")
    source = trace
if args.cli:
    default = GO_ORACLE.with_name(GO_ORACLE.name + "-trace") if args.trace else GO_ORACLE
    output = (args.output or default).resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["go", "build", *RELEASE_BUILD_FLAGS, "-o", str(output), "."],
                   cwd=source, env=environment, check=True)
    verify_source()
    print(output)
    raise SystemExit(0)

default = REFERENCE / "bin" / ("d2-oracle-trace" if args.trace else "d2-oracle")
output = (args.output or default).resolve()
output.parent.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory() as scratch:
    package = "cmd/d2rs-oracle"
    overlay = Path(scratch) / "overlay.json"
    overlay.write_text(json.dumps({"Replace": {str(source / package / "main.go"):
                                               str(ROOT / "tools/oracle/main.go")}}))
    subprocess.run(["go", "build", *RELEASE_BUILD_FLAGS, "-overlay", str(overlay),
                    "-o", str(output), f"./{package}"], cwd=source, env=environment, check=True)
verify_source()
record = {"source_commit": MANIFEST["d2"]["commit"],
          "go_toolchain": MANIFEST["d2"]["go_toolchain"],
          "binary_sha256": hashlib.sha256(output.read_bytes()).hexdigest(),
          "trace_patch_sha256": hashlib.sha256(expected).hexdigest() if args.trace else None}
oracle_provenance_path(output).write_text(json.dumps(record, indent=2) + "\n")
print(output)
