"""QA PoC (test-only): staging the deferral state must be safe when two commands stage at once.

`runs::start` restages the environment's manifest before every deferring command, so two
commands started together PUT /defer-state together. The server writes both to the same
`.manifest.json.tmp` name, so one can truncate the file the other is about to rename into place.
"""
import json
import os
import threading
import unittest

from tests.test_server import Base


class DeferStateConcurrency(Base):
    def test_concurrent_staging_never_fails_and_never_leaves_a_torn_manifest(self):
        big = {"nodes": {f"model.p.m{i}": {"sql": "select 1 " * 40} for i in range(3000)}}
        errors = []

        def hammer(tag):
            for _ in range(40):
                s, b = self.call("PUT", "/defer-state", {"manifest": dict(big, tag=tag)})
                if s != 200:
                    errors.append((s, b))

        ts = [threading.Thread(target=hammer, args=(t,)) for t in ("a", "b", "c")]
        [t.start() for t in ts]
        [t.join() for t in ts]
        self.assertEqual(errors[:3], [], f"{len(errors)} staging calls failed")
        # and a lone staging afterwards still works (no read-only temp file left behind)
        s, b = self.call("PUT", "/defer-state", {"manifest": {"nodes": {}}})
        self.assertEqual(s, 200, b)
        path = os.path.join(self.ws, "defer-state", "manifest.json")
        with open(path) as f:
            json.load(f)  # a torn file raises


if __name__ == "__main__":
    unittest.main()
