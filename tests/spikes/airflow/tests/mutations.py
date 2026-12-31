#!/usr/bin/env python3
"""One mutation per refusal of K-4: remove the check, and its own test must go red.

Runs inside the spike image, on a copy of the code. Each mutation replaces text that occurs
exactly once; the named test passes unmutated and fails mutated.
"""
from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GATE, SERVER, BACKEND = "broker/identity.py", "broker/fake_egret.py", "image/egret_spike/secrets.py"
BAD = "BrokerTest.test_bad_pod_tokens_are_401"

MUTATIONS = [  # (what is removed, file, old, new, test)
    ("no token", GATE, 'if scheme.lower() != "bearer" or not token:\n            raise Refused(401, "no_token")',
     'if False:\n            raise Refused(401, "no_token")', "BundleRuleTest.test_a_download_needs_a_token"),
    ("signature", GATE, '"require": ["exp", "iat", "aud", "iss", "sub"]}',
     '"require": ["exp", "iat", "aud", "iss", "sub"], "verify_signature": False,\n'
     '                                   "verify_exp": True, "verify_aud": True, "verify_iss": True}', BAD),
    ("audience", GATE, "audience=self.audience,\n", 'audience=jwt.decode(token, options={"verify_signature": False}).get("aud"),\n', BAD),
    ("issuer", GATE, "issuer=self.issuer, options", "options", BAD),
    ("expiry", GATE, '"require": ["exp", "iat", "aud", "iss", "sub"]}',
     '"require": ["exp", "iat", "aud", "iss", "sub"], "verify_exp": False}', BAD),
    ("bound to a pod", GATE, 'pod = bound["pod"]["name"]', 'pod = bound.get("pod", {}).get("name", "")', BAD),
    ("subject agrees", GATE, 'if claims["sub"] != f"system', 'if False and claims["sub"] != f"system',
     "PathTest.test_a_subject_that_disagrees_with_the_bound_claims_is_401"),
    ("namespace mapped", GATE, "environment = self.namespaces.get(namespace)",
     'environment = self.namespaces.get(namespace, "shop-prod")',
     "BrokerTest.test_an_unmapped_namespace_gets_nothing"),
    ("broker: workers only", GATE, "if account != WORKER:\n", "if False:\n",
     "BrokerTest.test_only_the_worker_service_account_is_a_broker_client"),
    ("broker: own environment", GATE,
     'if environment != self._environment_of(namespace):\n            raise Refused(403, "environment_not_mapped")\n        user',
     "self._environment_of(namespace)\n        user",
     "BrokerTest.test_a_worker_gets_the_token_of_its_environment_only"),
    ("known connection", GATE, 'if known is None:\n            raise Refused(404, "unknown_connection")',
     "known = known or {}", "ConnectionTest.test_refusals"),
    ("bundle: known account", GATE, "if account != WORKER and account not in READERS:", "if False:",
     "BundleRuleTest.test_an_unknown_service_account_reads_nothing"),
    ("bundle: own environment", GATE,
     'if environment != self._environment_of(namespace):\n            raise Refused(403, "environment_not_mapped")\n\n    def measure_pin',
     "self._environment_of(namespace)\n\n    def measure_pin",
     "BundleRuleTest.test_every_identity_reads_any_release_of_its_environment_only"),
    ("POST paths", SERVER, 'if not gate or self.path not in ("/broker/token", "/broker/connection"):',
     "if not gate:", "PathTest.test_only_the_broker_paths_take_a_post"),
    ("request shape", SERVER, 'raise identity.Refused(400, "bad_request") from None',
     'environment, name = "shop-prod", "egret_engine"', "ConnectionTest.test_refusals"),
    ("backend: refusal is final", BACKEND, "if exc.code in (401, 403):", "if False:",
     "SecretsBackendTest.test_a_refusal_is_final_and_names_no_token"),
    ("backend: unknown name", BACKEND, "if exc.code == 404:\n                return None\n            ", "",
     "SecretsBackendTest.test_an_unknown_name_is_left_to_other_backends"),
    ("connection's own lifetime", GATE, 'if lifetime := known.pop("lifetime", None):',
     'if lifetime := known.pop("lifetime", None) and None:',
     "ConnectionTest.test_a_connection_can_give_its_token_a_lifetime_of_its_own"),
    ("token in extra", GATE, 'if key := known.pop("token_extra", None):',
     'if key := known.pop("token_extra", None) and None:',
     "ConnectionTest.test_a_connection_can_carry_the_token_in_extra_too"),
]


def run(tree: Path, test: str) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, str(tree / "tests" / "test_identity.py"), test],
                          capture_output=True, text=True, timeout=300)


def main() -> int:
    survived = 0
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp)
        for folder in ("image", "broker", "tests"):
            shutil.copytree(ROOT / folder, tree / folder)
        for what, file, old, new, test in MUTATIONS:
            path = tree / file
            original = path.read_text()
            if original.count(old) != 1:
                print(f"BROKEN    {what}: the text to replace occurs {original.count(old)} times")
                survived += 1
                continue
            control = run(tree, test)
            path.write_text(original.replace(old, new))
            mutated = run(tree, test)
            path.write_text(original)
            red = control.returncode == 0 and mutated.returncode != 0 and "Ran 1 test" in mutated.stderr
            print(f"{'RED ' if red else 'SURVIVED'}  {what}: {test}")
            survived += not red
    print(f"{len(MUTATIONS) - survived}/{len(MUTATIONS)} mutations caught")
    return 1 if survived else 0


if __name__ == "__main__":
    sys.exit(main())
