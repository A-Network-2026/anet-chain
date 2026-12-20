#!/usr/bin/env python3
"""Aggregates the benchmark runs in a run.sh output (default raw-output.txt):
for every operation, the median of the per-run medians and their range, and
the same for the throughput rounds. Prints Markdown."""
import re
import statistics
import sys
from collections import OrderedDict

text = open(sys.argv[1] if len(sys.argv) > 1 else "raw-output.txt", encoding="utf-8").read()
runs = re.split(r"^### Run \d+ of \d+.*$", text, flags=re.M)[1:]
if not runs:
    sys.exit("no benchmark runs found")
runs[-1] = runs[-1].split("## Upstream known-answer tests")[0]


def table(run, heading):
    section = run.split(heading, 1)[1].split("\n## ", 1)[0]
    rows = []
    for line in section.splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if line.startswith("|") and len(cells) > 2 and not set(cells[0]) <= set("-:") and cells[0] not in ("Scheme", "Verification workload"):
            rows.append(cells)
    return rows


timings = OrderedDict()
for run in runs:
    for scheme, op, n, median, *_ in table(run, "## Summary table (single thread)"):
        timings.setdefault((scheme, op), []).append(float(median))
tput = OrderedDict()
for run in runs:
    for what, one_med, one_best, all_med, all_best in table(run, "## Verification throughput (wall clock"):
        tput.setdefault(what, []).append((float(one_med), float(one_best), float(all_med), float(all_best)))


def fmt(x):
    return f"{x:,.0f}" if x >= 1000 else f"{x:.1f}" if x >= 10 else f"{x:.2f}"


print(f"| Scheme | Operation | median µs ({len(runs)} runs) | range of run medians µs | ops/s per core |")
print("|---|---|---:|---:|---:|")
for (scheme, op), values in timings.items():
    mid = statistics.median(values)
    print(f"| {scheme} | {op} | {fmt(mid)} | {fmt(min(values))}–{fmt(max(values))} | {fmt(1e6 / mid)} |")
print()
print(f"| Verification workload | 1 thread, median of rounds (/s) | all threads, median of rounds (/s) | all threads, best round (/s) |")
print("|---|---:|---:|---:|")
for what, values in tput.items():
    one = statistics.median(v[0] for v in values)
    all_med = statistics.median(v[2] for v in values)
    all_best = max(v[3] for v in values)
    print(f"| {what} | {fmt(one)} | {fmt(all_med)} | {fmt(all_best)} |")
