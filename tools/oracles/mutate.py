#!/usr/bin/env python3
"""Planted-fault check: does the test suite notice when the code is wrong?

A fault list is a JSON array of {"file", "name", "old", "new"} (optionally "equivalent": "reason" for a
change that cannot alter any behaviour). For each fault the script replaces `old` by `new` in `file`
(`old` must occur exactly once), runs the tests, and restores the file. A fault is

  caught           the tests failed (or the faulty code no longer compiled: reported separately)
  SURVIVED         the tests passed with wrong code: a test is missing
  equivalent       listed as unable to change behaviour; reported, not counted as a survivor
  STALE            `old` is not in the file exactly once: the list needs updating

Run it on a clean checkout or with nothing else editing the files: it edits sources in place and puts
them back in a `finally` block and on SIGINT/SIGTERM.

Usage: mutate.py FAULTS.json [--test "cargo test -p wanjiru-codecs --offline"] [--filter SUBSTR ...]
                 [--start N] [--check-patterns]
"""
import argparse
import atexit
import json
import os
import signal
import subprocess
import sys
import time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
originals = {}


def restore():
    for path, text in originals.items():
        with open(path, "w") as f:
            f.write(text)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("faults")
    ap.add_argument("--test", default="cargo test -p wanjiru-codecs --offline")
    ap.add_argument("--filter", nargs="*", default=[])
    ap.add_argument("--start", type=int, default=0)
    ap.add_argument("--check-patterns", action="store_true")
    args = ap.parse_args()
    faults = json.load(open(args.faults))
    if args.filter:
        faults = [f for f in faults if any(s in f["name"] for s in args.filter)]
    faults = faults[args.start:]

    atexit.register(restore)
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, lambda *_: sys.exit(130))

    # No colour codes in the text this script searches. The toolchain is the caller's: run it with the one the
    # repository pins (rust-toolchain.toml), or set RUSTUP_TOOLCHAIN to the one you have.
    env = dict(os.environ, CARGO_TERM_COLOR="never")
    counts = {"caught": 0, "did not compile": 0, "SURVIVED": 0, "equivalent": 0, "STALE": 0}
    survivors = []
    for i, fault in enumerate(faults):
        path = os.path.join(ROOT, fault["file"])
        if path not in originals:
            originals[path] = open(path).read()
        text = originals[path]
        if text.count(fault["old"]) != 1:
            counts["STALE"] += 1
            print(f"[{i + args.start}] STALE      {fault['name']} ({text.count(fault['old'])} occurrences)")
            continue
        if args.check_patterns:
            continue
        started = time.time()
        with open(path, "w") as f:
            f.write(text.replace(fault["old"], fault["new"]))
        try:
            r = subprocess.run(args.test, shell=True, cwd=ROOT, env=env, capture_output=True, text=True)
        finally:
            with open(path, "w") as f:
                f.write(text)
        out = r.stdout + r.stderr
        if r.returncode == 0:
            status = "equivalent" if fault.get("equivalent") else "SURVIVED"
        elif "error[E" in out or "could not compile" in out:
            status = "did not compile"
        else:
            status = "caught"
        if fault.get("equivalent") and status == "caught":
            status = "caught"  # an "equivalent" fault that is caught is simply caught
        counts[status] += 1
        if status == "SURVIVED":
            survivors.append(fault["name"])
        print(f"[{i + args.start}] {status:11s} {fault['name']} ({time.time() - started:.0f}s)")
        sys.stdout.flush()
    print()
    print("  ".join(f"{k}: {v}" for k, v in counts.items()))
    if survivors:
        print("survivors:")
        for s in survivors:
            print("  ", s)
    sys.exit(1 if survivors or counts["STALE"] else 0)


if __name__ == "__main__":
    main()
