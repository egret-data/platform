"""Row 7: 1,000 and 1,001 ids. EmptyOperator tasks are ended by the scheduler, so no worker runs."""

import json
import urllib.request

from common import *

import lib  # noqa: E402 - found through common's path

D = "many"
deploy("m7", {D: dag_source(D, ['for i in range(1001):', '    EmptyOperator(task_id=f"t{i:04d}")'])}, limit=120)
active(D)


def raw(body):
    data = json.dumps(body).encode()
    req = urllib.request.Request(lib.BASE + f"/api/v2/dags/{D}/clearTaskInstances", data=data, method="POST",
                                 headers={"Content-Type": "application/json", "Authorization": f"Bearer {lib._token}"})
    (code, size, total), secs = timed(lambda: send(req))
    return code, len(data), size, total, secs


def send(req):
    with urllib.request.urlopen(req, timeout=120) as resp:
        payload = resp.read()
        return resp.status, len(payload), json.loads(payload)["total_entries"]


for n in (1000, 1001):
    for attempt in (1, 2, 3):
        r = f"n{n}_{attempt}"
        assert fresh(D, r, 240) == "success"
        listed, secs = timed(lambda: tis(D, r))
        wanted = [t["id"] for _, t in sorted(listed.items())][:n]
        log(f"row7 {n} ids, attempt {attempt}: listing {len(listed)} in pages of 100 took {secs}s")
        for dry in (True, False):
            code, sent, got, total, secs = raw(body_by_ids(r, wanted, dry_run=dry))
            log(f"row7 {n} ids dry_run={dry}: status {code}, request {sent} B, answer {got} B, {total} entries, {secs}s")
        log("  run ends", ended(D, r, 240))
