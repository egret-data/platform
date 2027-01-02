# Run inside a pod of the instance: can each target of targets.json be reached?
import json, os, socket, sys, time
from concurrent.futures import ThreadPoolExecutor

def reach(host, port):
    for _ in range(5):
        try:
            socket.create_connection((host, port), timeout=2).close()
            return "open"
        except OSError:
            time.sleep(1)
    return "closed"

def resolve(name):
    for _ in range(3):
        try:
            socket.getaddrinfo(name, 443)
            return "open"
        except OSError:
            time.sleep(2)
    return "closed"

with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "targets.json")) as f:
    targets = json.load(f)
time.sleep(10)  # a network policy takes a moment
with ThreadPoolExecutor(16) as pool:  # one after another takes minutes when all are closed
    def each(entries, one):
        return dict(zip(entries, pool.map(one, entries.values())))
    result = {kind: each(targets[kind], lambda t: reach(*t)) for kind in ("allowed", "forbidden")}
    result["dns"] = each(targets["dns"], resolve)
with open(sys.argv[1] + ".part", "w") as f:
    json.dump(result, f)
os.replace(sys.argv[1] + ".part", sys.argv[1])
