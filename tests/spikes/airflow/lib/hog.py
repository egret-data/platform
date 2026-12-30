"""The decision of `stack verify`'s hog check (plan Task 1, `hog_dies_inside_node`).

A pod without a memory limit is killed by the kernel inside the node's cgroup at the node's cap,
so the kubelet cannot report OOMKilled. Containment is proven by the node's own counters (Lead's
decision, 2026-12-30): the container exited non-zero, the node's `oom_kill` counter rose during
the test, `memory.peak` stayed within the cap, swap stayed 0, the host lost at most 15 GB, the
node is Ready again, and the hog really allocated at least 10 GiB.

Reads one `key=value ...` record on stdin; exit 0 = pass.
"""

import sys

MAX_HOST_DROP_MIB = 15 * 1024
MIN_ALLOCATED_MIB = 10 * 1024
FIELDS = (
    "exit_code",
    "oom_kill_before",
    "oom_kill_after",
    "peak_bytes",
    "cap_bytes",
    "swap_bytes",
    "drop_mib",
    "node_ready",
    "allocated_mib",
)


def parse(text):
    """A record of key=value tokens, spread over lines or one line, as a dict."""
    record = {}
    for line in text.splitlines():
        for token in line.split():
            if "=" in token:
                key, value = token.split("=", 1)
                record[key] = value
    return record


def decide(record):
    """(ok, reasons) for a measured record. A missing or non-numeric field fails."""
    values = {}
    for field in FIELDS:
        raw = record.get(field)
        if raw is None or str(raw).strip() == "":
            return False, [f"{field} was not measured"]
        try:
            values[field] = int(str(raw).strip())
        except ValueError:
            return False, [f"{field} is not a number: {raw!r}"]
    v = values
    reasons = []
    if v["exit_code"] == 0:
        reasons.append("the container exited 0")
    if v["oom_kill_after"] <= v["oom_kill_before"]:
        reasons.append(f"node oom_kill did not rise ({v['oom_kill_before']} -> {v['oom_kill_after']})")
    if v["cap_bytes"] <= 0:
        reasons.append("the node cap was not read")
    elif v["peak_bytes"] > v["cap_bytes"]:
        reasons.append(f"node memory.peak {v['peak_bytes']} is above the cap {v['cap_bytes']}")
    if v["swap_bytes"] != 0:
        reasons.append(f"swap.current is {v['swap_bytes']}, not 0")
    if v["drop_mib"] > MAX_HOST_DROP_MIB:
        reasons.append(f"host MemAvailable fell by {v['drop_mib']} MiB, more than {MAX_HOST_DROP_MIB}")
    if v["node_ready"] != 1:
        reasons.append("the node is not Ready after the test")
    if v["allocated_mib"] < MIN_ALLOCATED_MIB:
        reasons.append(f"the hog allocated {v['allocated_mib']} MiB, less than {MIN_ALLOCATED_MIB}")
    return not reasons, reasons


def main():
    ok, reasons = decide(parse(sys.stdin.read()))
    if ok:
        print("PASS  hog_dies_inside_node")
        return 0
    print("FAIL  hog_dies_inside_node: " + "; ".join(reasons))
    return 1


if __name__ == "__main__":
    sys.exit(main())
