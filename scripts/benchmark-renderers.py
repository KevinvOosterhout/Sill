"""Compare the two macOS renderers in the same release binary."""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

if sys.platform != "darwin":
    sys.exit("This comparison requires a macOS desktop session.")

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--idle", action="store_true", help="measure eight idle seconds per run")
parser.add_argument("--second-window", action="store_true", help="keep a second project open")
parser.add_argument("--latency", choices=("1", "2"), help="requested Metal frame queue depth")
args = parser.parse_args()
env = {k: v for k, v in os.environ.items() if not k.startswith("SILL_BENCH_")}
if args.idle:
    env["SILL_BENCH_IDLE"] = "1"
if args.second_window:
    env["SILL_BENCH_SECOND_WINDOW"] = "1"
if args.latency:
    env["SILL_BENCH_LATENCY"] = args.latency
workloads = ["idle"] if args.idle else ["typing", "scrolling"]

root = Path(__file__).resolve().parents[1]
subprocess.run(
    ["cargo", "build", "--release", "--locked", "--features", "renderer-bench",
     "--target-dir", "target"],
    cwd=root, check=True,
)
binary = root / "target/release/sill"
samples = []
for renderer in ("metal", "opengl", "opengl", "metal", "metal", "opengl"):
    with tempfile.TemporaryDirectory() as config:
        result = subprocess.run(
            [binary, "--benchmark-renderer"],
            cwd=root, check=True, timeout=90, text=True, stdout=subprocess.PIPE,
            env=dict(env, SILL_CONFIG_DIR=config, SILL_RENDERER=renderer),
        )
    rows = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    if ([r["workload"] for r in rows] != workloads
            or any(r["renderer"] != renderer for r in rows)):
        sys.exit(f"Invalid or incomplete {renderer} benchmark: {result.stdout}")
    for row in rows:
        print(json.dumps(row), flush=True)
    samples.extend(rows)

if not args.idle and len({(tuple(r["size"]), r["scale"]) for r in samples}) != 1:
    sys.exit("Window size or scale changed between runs. Retry on one display.")

print("Medians across three runs per backend")
fields = ("cpu_percent", "frames") if args.idle else ("median_ms", "p95_ms", "cpu_ms", "peak_mib")
for workload in workloads:
    for renderer in ("metal", "opengl"):
        runs = [r for r in samples if r["renderer"] == renderer and r["workload"] == workload]
        print(workload, renderer, *(f"{key}={median(r[key] for r in runs):.3f}"
              for key in fields))
