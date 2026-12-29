"""Small readings of `kubectl -o json` for `stack`, from stdin.

fits.py <MiB>    how many more pods of that request the node's allocatable memory holds
fits.py count    "<running> <pending for lack of memory>"
fits.py pods     JSON list of namespace/name and phase
"""

import json
import sys

UNITS = {"Ki": 2**10, "Mi": 2**20, "Gi": 2**30, "k": 10**3, "M": 10**6, "G": 10**9}


def quantity(text):
    for suffix, factor in UNITS.items():
        if text.endswith(suffix):
            return int(float(text[: -len(suffix)]) * factor)
    return int(text)


def requested(pod):
    return sum(
        quantity(c.get("resources", {}).get("requests", {}).get("memory", "0"))
        for c in pod["spec"]["containers"]
    )


def fits(items, mib):
    allocatable = sum(quantity(i["status"]["allocatable"]["memory"]) for i in items if i["kind"] == "Node")
    used = sum(
        requested(i)
        for i in items
        if i["kind"] == "Pod" and i.get("status", {}).get("phase") in ("Running", "Pending")
    )
    return max(0, (allocatable - used) // (mib * 2**20))


def count(items):
    running = sum(i["status"]["phase"] == "Running" for i in items)
    starved = sum(
        i["status"]["phase"] == "Pending"
        and any("Insufficient memory" in c.get("message", "") for c in i["status"].get("conditions", []))
        for i in items
    )
    return f"{running} {starved}"


if __name__ == "__main__":
    items = json.load(sys.stdin)["items"]
    arg = sys.argv[1]
    if arg == "count":
        print(count(items))
    elif arg == "pods":
        print(json.dumps([[f'{i["metadata"]["namespace"]}/{i["metadata"]["name"]}', i["status"]["phase"]] for i in items]))
    else:
        print(fits(items, int(arg)))
