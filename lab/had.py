#!/usr/bin/env python3
"""How many processors groups of VMMs have, by the kernel's own count: had.py SECONDS "PID PID..." "PID..." ...

All counts are read by one process within a few milliseconds, so that none runs on while the others are being read."""
import glob, json, sys, time


def ran(pids):
    total = 0
    for pid in pids.split():
        for path in glob.glob(f"/proc/{pid}/task/*/schedstat"):
            total += int(open(path).read().split()[0])
    return total


seconds, groups = float(sys.argv[1]), sys.argv[2:]
begun, before = time.monotonic_ns(), [ran(g) for g in groups]
time.sleep(seconds)
ended, after = time.monotonic_ns(), [ran(g) for g in groups]
had = [(b - a) / (ended - begun) for a, b in zip(before, after)]
print(json.dumps({"cpus": [round(h, 3) for h in had], "first_percent": round(100 * had[0] / max(sum(had), 1e-9), 1)}))
