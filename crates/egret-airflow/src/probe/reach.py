# TCP reachability, reported in the pod's termination message. PLAN: {"closed": bool,
# "allowed": [host, port], "targets": [[host, port]]}. "closed": a target counts as unreachable
# after 5 failures in a row, tried for at most 60 s; otherwise one success in 5 tries is enough.
import json, os, socket, threading, time

plan = json.loads(os.environ["PLAN"])


def connects(target):
    try:
        socket.create_connection((target[0], target[1]), 2).close()
        return True
    except OSError:
        return False


def reaches(target, closed):
    if not closed:
        for _ in range(5):
            if connects(target):
                return True
            time.sleep(1)
        return False
    failures, end = 0, time.monotonic() + 60
    while failures < 5:
        ok = connects(target)
        failures = 0 if ok else failures + 1
        if ok and time.monotonic() > end:
            return True
        time.sleep(1)
    return False


# first something that may be reached
allowed = reaches(plan["allowed"], False)
seen = ["0"] * len(plan["targets"])


def probe(i, target):
    seen[i] = "1" if reaches(target, plan["closed"]) else "0"


threads = [threading.Thread(target=probe, args=(i, t)) for i, t in enumerate(plan["targets"])]
for t in threads:
    t.start()
for t in threads:
    t.join()
with open("/dev/termination-log", "w") as out:
    json.dump({"allowed": allowed, "targets": "".join(seen)}, out)
